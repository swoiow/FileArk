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

/// Safe drain result; remaining shell references expired the invisible
/// idle allowance, rather than completing normally.
#[derive(Debug, Clone, Copy)]
pub struct DrainReport {
    pub elapsed: Duration,
    pub shell_refs_remaining: i32,
}

/// After the last window closed, release our shell reference and keep the STA
/// pumping. An accepted app operation (copy/recycle rollback, extraction
/// stage, remote cleanup) may still need that apartment even when no shell
/// reference exists. No timeout kills an active app operation; the caller
/// supplies cooperative cancellation and network-owned abort boundaries.
/// An unknown shell reference has only the pre-existing invisible idle
/// allowance, while a visible native copy/question keeps the process alive.
pub fn linger(
    own: Option<IUnknown>,
    idle: Duration,
    app_jobs: impl FnMut() -> bool,
) -> DrainReport {
    linger_while(own, idle, any_window_shown, app_jobs)
}

fn linger_while(
    own: Option<IUnknown>,
    idle: Duration,
    window_shown: impl Fn() -> bool,
    mut app_jobs: impl FnMut() -> bool,
) -> DrainReport {
    let start = Instant::now();
    let held = own.is_some();
    drop(own);
    let mut shown = Instant::now();
    let remaining = loop {
        let jobs = app_jobs();
        let refs = if held { others() } else { 0 };
        // An application job may itself hand work to a shell thread late
        // in the drain. Its invisible idle allowance starts after that
        // known operation ends, not in the middle of it.
        if refs > 0 && (jobs || window_shown()) {
            shown = Instant::now();
        }
        if !drain_pending(jobs, refs, shown.elapsed(), idle) {
            break refs.max(0);
        }
        unsafe {
            MsgWaitForMultipleObjects(None, false, 100, QS_ALLINPUT);
            let mut msg = MSG::default();
            // Even a stream of heartbeat or other posted messages must return
            // to the shutdown policy and cancellation checks.
            for _ in 0..64 {
                if !PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                    break;
                }
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    };
    if held {
        // Only clear a reference that this process successfully installed.
        unsafe { SHSetInstanceExplorer(None::<&IUnknown>) };
    }
    DrainReport {
        elapsed: start.elapsed(),
        shell_refs_remaining: remaining,
    }
}

/// Pure drain policy: only unknown, invisible shell references expire.
fn drain_pending(jobs: bool, shell_refs: i32, invisible: Duration, idle: Duration) -> bool {
    jobs || (shell_refs > 0 && invisible < idle)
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
#[path = "process_ref_tests.rs"]
mod tests;

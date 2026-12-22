//! Single-instance plumbing (named mutex + WM_COPYDATA hand-off) and external launchers.

use std::path::Path;

use windows::Win32::Foundation::{
    CloseHandle,
    E_FAIL,
    ERROR_ALREADY_EXISTS,
    ERROR_TIMEOUT,
    GetLastError,
    HANDLE,
    HWND,
    LPARAM,
    WPARAM,
};
use windows::Win32::System::DataExchange::COPYDATASTRUCT;
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::{
    FindWindowExW,
    GA_ROOT,
    GetAncestor,
    GetClassNameW,
    GetPropW,
    IsHungAppWindow,
    SMTO_ABORTIFHUNG,
    SMTO_NORMAL,
    SW_SHOWNORMAL,
    SendMessageTimeoutW,
    SetForegroundWindow,
    SetPropW,
    WM_COPYDATA,
};
use windows::core::{Error, HSTRING, PCWSTR, Result, w};

/// Arguments for a separate window on `folder`. A command line is readable by the user's other processes, so a
/// name that carries a password (an FTP URL) opens the start place instead, as does a link (a bookmark can hold one).
pub fn new_window_args(folder: &str) -> Vec<String> {
    let mut a = vec!["--new-window".to_string()];
    // A name with a line break stays out too: the hand-off payload has one value per line.
    let plain = !folder.is_empty()
        && !folder.starts_with(['-', '/'])
        && !folder.chars().any(char::is_control);
    if plain
        && rexplorer_core::folder::is_place_name(folder)
        && crate::connect::redact(folder) == folder
    {
        a.push(folder.to_string());
    }
    a
}

/// Ctrl+N: starts another process that owns its own window.
pub fn open_new_window(folder: &str) -> bool {
    std::env::current_exe()
        .and_then(|exe| std::process::Command::new(exe).args(new_window_args(folder)).spawn())
        .is_ok()
}

pub const COPYDATA_MAGIC: usize = 0x5245584;

pub struct Guard(HANDLE);

impl Drop for Guard {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

/// Instances are single per settings folder: a launch with another %APPDATA% (the smoke test's scratch profiles)
/// runs beside the user's window instead of handing off to it.
fn group() -> usize {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    rexplorer_core::settings::dir().to_string_lossy().to_lowercase().hash(&mut h);
    h.finish() as usize | 1
}

const GROUP_PROP: PCWSTR = w!("RexplorerGroup");

/// Some(guard) if this is the first instance; None if another already holds the mutex.
pub fn claim() -> Option<Guard> {
    claim_group(group())
}

fn claim_group(group: usize) -> Option<Guard> {
    unsafe {
        let name = HSTRING::from(format!("Local\\rexplorer-single-instance-{group:x}"));
        let h = CreateMutexW(None, false, &name).ok()?;
        if GetLastError() == ERROR_ALREADY_EXISTS {
            let _ = CloseHandle(h);
            None
        } else {
            Some(Guard(h))
        }
    }
}

/// Tags the main window with this instance's group, for `find_main_window`.
pub fn mark(hwnd: HWND) {
    unsafe {
        let _ = SetPropW(hwnd, GROUP_PROP, Some(HANDLE(group() as *mut _)));
    }
}

// Signals for scripts/budgets.ps1 (#48), read from outside with GetProp: the tick count (ms since boot) of the first
// paint, how many folder loads have finished, the tick count of the last one, and the slowest UI-thread message.
const PAINTED_PROP: PCWSTR = w!("rexplorer.painted");
const LOADS_PROP: PCWSTR = w!("rexplorer.loads");
const LOAD_TICK_PROP: PCWSTR = w!("rexplorer.loadtick");
const SLOWEST_PROP: PCWSTR = w!("rexplorer.slowest");
const SLOWEST_MSG_PROP: PCWSTR = w!("rexplorer.slowestmsg");
const HASHED_PROP: PCWSTR = w!("rexplorer.hashed");

fn set_prop(hwnd: HWND, name: PCWSTR, v: usize) {
    unsafe {
        let _ = SetPropW(hwnd, name, Some(HANDLE(v as *mut _)));
    }
}

fn tick() -> usize {
    // Never 0: a property of 0 reads the same as no property.
    (unsafe { windows::Win32::System::SystemInformation::GetTickCount64() } as usize).max(1)
}

/// Files the SHA-256 column has read so far (`own_cols::HASHED`).
pub fn signal_hashed(hwnd: HWND, n: usize) {
    set_prop(hwnd, HASHED_PROP, n);
}

/// Called on every paint; the property keeps the first one. Whether this was it.
pub fn signal_painted(hwnd: HWND) -> bool {
    let first = unsafe { GetPropW(hwnd, PAINTED_PROP) }.0.is_null();
    if first {
        set_prop(hwnd, PAINTED_PROP, tick());
    }
    first
}

/// A folder load finished and its items are on screen.
pub fn signal_loaded(hwnd: HWND) {
    set_prop(
        hwnd,
        LOADS_PROP,
        unsafe { GetPropW(hwnd, LOADS_PROP) }.0 as usize + 1,
    );
    set_prop(hwnd, LOAD_TICK_PROP, tick());
}

/// The UI thread's slowest message so far (`watchdog::timed`): `rexplorer.slowest` in ms, `rexplorer.slowestmsg` as
/// (message << 32) | low 32 bits of wParam.
pub fn signal_slowest(hwnd: HWND, ms: usize, msg: u64) {
    set_prop(hwnd, SLOWEST_PROP, ms.max(1));
    set_prop(hwnd, SLOWEST_MSG_PROP, msg as usize);
}

/// The main window of this settings folder's instance.
pub fn find_main_window() -> Option<HWND> {
    let mut after = None;
    while let Ok(h) = unsafe { FindWindowExW(None, after, w!("RexplorerMain"), PCWSTR::null()) } {
        if unsafe { GetPropW(h, GROUP_PROP) }.0 as usize == group() {
            return Some(h);
        }
        after = Some(h);
    }
    None
}

/// Another rexplorer window, of any profile, whose part is `at` (a child or the window itself); not `own`.
pub fn other_main_window(at: HWND, own: HWND) -> Option<HWND> {
    unsafe {
        let root = GetAncestor(at, GA_ROOT);
        let mut class = [0u16; 16];
        let n = GetClassNameW(root, &mut class).max(0) as usize;
        (root != own
            && !root.is_invalid()
            && String::from_utf16_lossy(&class[..n]) == "RexplorerMain")
            .then_some(root)
    }
}

/// A tab released at `pt` lands on a window only inside the frame a person sees (`frame`: DWM's extended frame
/// bounds, without the invisible resize border and the shadow) of a window that is `shown` (visible, not
/// minimized, not cloaked on another virtual desktop).
fn lands_on(pt: (i32, i32), frame: windows::Win32::Foundation::RECT, shown: bool) -> bool {
    shown && pt.0 >= frame.left && pt.0 < frame.right && pt.1 >= frame.top && pt.1 < frame.bottom
}

/// `lands_on` for window `w`. WindowFromPoint also answers a top-level window for the ~8 px invisible resize border
/// around its visible edge, so a release just beside it counted as over it.
pub fn release_lands_on(w: HWND, pt: (i32, i32)) -> bool {
    use windows::Win32::Foundation::RECT;
    use windows::Win32::Graphics::Dwm::{
        DWMWA_CLOAKED,
        DWMWA_EXTENDED_FRAME_BOUNDS,
        DwmGetWindowAttribute,
    };
    use windows::Win32::UI::WindowsAndMessaging::{GetWindowRect, IsIconic, IsWindowVisible};
    unsafe {
        let mut cloaked = 0u32;
        let _ = DwmGetWindowAttribute(w, DWMWA_CLOAKED, (&mut cloaked as *mut u32).cast(), 4);
        let mut frame = RECT::default();
        if DwmGetWindowAttribute(
            w,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            (&mut frame as *mut RECT).cast(),
            size_of::<RECT>() as u32,
        )
        .is_err()
        {
            let _ = GetWindowRect(w, &mut frame);
        }
        lands_on(
            pt,
            frame,
            IsWindowVisible(w).as_bool() && !IsIconic(w).as_bool() && cloaked == 0,
        )
    }
}

/// The hand-off that opens `place` in a new tab of the receiving window.
pub fn tab_payload(place: &str) -> String {
    rexplorer_core::cli::payload(&rexplorer_core::cli::Args {
        paths: vec![place.to_string()],
        new_tab: true,
        ..Default::default()
    })
}

pub fn send(hwnd: HWND, payload: &str) -> bool {
    let wide: Vec<u16> = payload.encode_utf16().chain(Some(0)).collect();
    let cds = COPYDATASTRUCT {
        dwData: COPYDATA_MAGIC,
        cbData: (wide.len() * 2) as u32,
        lpData: wide.as_ptr() as *mut _,
    };
    // The receiver's answer: 1 when it took the hand-off, 0 when it refused it (another protocol version).
    let mut answer = 0usize;
    unsafe {
        let mut call = |flags, ms| {
            SendMessageTimeoutW(
                hwnd,
                WM_COPYDATA,
                WPARAM(0),
                LPARAM(&cds as *const _ as isize),
                flags,
                ms,
                Some(&mut answer as *mut usize),
            )
        };
        let mut r = call(SMTO_ABORTIFHUNG, 3000);
        // A busy UI thread is not a dead one: wait longer before this launch becomes a second window. Read before
        // anything else can clobber the error; other failures (access denied) and a hung window fall through unchanged.
        if r.0 == 0 && GetLastError() == ERROR_TIMEOUT && !IsHungAppWindow(hwnd).as_bool() {
            r = call(SMTO_NORMAL, 10_000);
        }
        let _ = SetForegroundWindow(hwnd);
        r.0 != 0 && answer == 1
    }
}

/// `lparam` must be the LPARAM of a WM_COPYDATA message (or a valid COPYDATASTRUCT pointer).
pub fn receive(lparam: LPARAM) -> Option<String> {
    unsafe {
        let cds = (lparam.0 as *const COPYDATASTRUCT).as_ref()?;
        if cds.dwData != COPYDATA_MAGIC || cds.lpData.is_null() {
            return None;
        }
        let words = std::slice::from_raw_parts(cds.lpData as *const u16, cds.cbData as usize / 2);
        let end = words.iter().position(|&c| c == 0).unwrap_or(words.len());
        Some(String::from_utf16_lossy(&words[..end]))
    }
}

fn exec(file: &HSTRING, params: &HSTRING, dir: &HSTRING) -> bool {
    unsafe { ShellExecuteW(None, w!("open"), file, params, dir, SW_SHOWNORMAL).0 as isize > 32 }
}

/// Windows Terminal's arguments for a tab in `dir`. It splits its command line on every unescaped `;`, so each one is
/// escaped; a quote or a control character cannot be passed safely and gives None.
fn wt_params(dir: &str) -> Option<String> {
    if dir.chars().any(|c| c == '"' || c.is_control()) {
        return None;
    }
    // A trailing backslash would escape the closing quote (`"C:\"` reads as `C:"`).
    let bs = if dir.ends_with('\\') { "\\" } else { "" };
    Some(format!("-d \"{}{bs}\"", dir.replace(';', "\\;")))
}

pub fn open_terminal(dir: &Path) -> Result<()> {
    let params = dir
        .to_str()
        .filter(|_| dir.is_dir())
        .and_then(wt_params)
        .ok_or_else(|| Error::from(E_FAIL))?;
    let d = HSTRING::from(dir.as_os_str());
    // Absolute paths: ShellExecute resolves a bare name against the working directory (the browsed folder) first.
    // The Store alias is a reparse point `is_file` cannot follow.
    let alias = std::env::var_os("LOCALAPPDATA")
        .map(|l| Path::new(&l).join(r"Microsoft\WindowsApps\wt.exe"))
        .filter(|a| a.symlink_metadata().is_ok());
    if alias.is_some_and(|exe| exec(&HSTRING::from(exe.as_os_str()), &HSTRING::from(params), &d)) {
        return Ok(());
    }
    let cmd_exe =
        Path::new(&std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into()))
            .join(r"System32\cmd.exe");
    if exec(&HSTRING::from(cmd_exe.as_os_str()), &HSTRING::new(), &d) {
        Ok(())
    } else {
        Err(Error::from(E_FAIL))
    }
}

pub fn open_default_app(path: &Path) -> Result<()> {
    let p = HSTRING::from(path.display().to_string());
    let r = unsafe {
        ShellExecuteW(
            None,
            w!("open"),
            &p,
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        )
    };
    if r.0 as isize > 32 {
        Ok(())
    } else {
        Err(Error::from(E_FAIL))
    }
}

/// Windows starts the app again after a restart for an update or a patch, never after a crash or a hang (the crash
/// handler's `--recover` does that).
pub const RESTART_FLAGS: windows::Win32::System::Recovery::REGISTER_APPLICATION_RESTART_FLAGS =
    windows::Win32::System::Recovery::REGISTER_APPLICATION_RESTART_FLAGS(
        windows::Win32::System::Recovery::RESTART_NO_CRASH.0
            | windows::Win32::System::Recovery::RESTART_NO_HANG.0,
    );

/// The arguments Windows restarts a window's process with: the main window `--restart` (its tabs are in the session
/// file); a separate window `--new-window` and its tabs' places, those a command line may carry (`new_window_args`),
/// as many as fit Windows' 1024 characters.
pub fn restart_command(secondary: bool, names: &[&str]) -> String {
    if !secondary {
        return "--restart".into();
    }
    let mut line = String::from("--new-window");
    for n in names {
        let Some(place) = new_window_args(n).into_iter().nth(1) else {
            continue;
        };
        let arg = format!(" {}", rexplorer_core::crash::quote_arg(&place));
        if line.len() + arg.len() >= 1024 {
            break;
        }
        line.push_str(&arg);
    }
    line
}

#[cfg(test)]
#[path = "instance_tests.rs"]
mod tests;

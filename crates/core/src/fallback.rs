//! Windows Explorer, by full path: once rexplorer is installed, `explorer.exe` by bare name (ShellExecute consults
//! App Paths) launches rexplorer itself.
use std::path::PathBuf;

use windows::Win32::Foundation::{CloseHandle, E_FAIL, HWND};
use windows::Win32::System::Threading::{
    CreateProcessW,
    PROCESS_CREATION_FLAGS,
    PROCESS_INFORMATION,
    STARTUPINFOW,
};
use windows::Win32::UI::Shell::{SEE_MASK_NOASYNC, SHELLEXECUTEINFOW, ShellExecuteExW};
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
use windows::core::{Error, HSTRING, PCWSTR, PWSTR, Result};

/// `%SystemRoot%\explorer.exe`.
pub fn explorer_exe() -> PathBuf {
    PathBuf::from(std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into()))
        .join("explorer.exe")
}

/// Opens a folder in Windows Explorer. Accepts paths and `::{CLSID}` parsing names alike. A name with a quote or a
/// control character is refused: it would end the quoted argument and add Explorer arguments of its own. So is text
/// that names a link (`folder::is_place_name`): Explorer would start its program. Explorer also runs a file it is
/// given, so callers pass only places the shell already called folders (a loaded tab, `ShellFolder::parse`).
pub fn open_in_explorer(parsing_name: &str) -> Result<()> {
    if parsing_name.chars().any(|c| c == '"' || c.is_control())
        || !crate::folder::is_place_name(parsing_name)
    {
        return Err(Error::from(windows::Win32::Foundation::E_INVALIDARG));
    }
    let file = HSTRING::from(explorer_exe().as_os_str());
    let params = HSTRING::from(format!("\"{parsing_name}\""));
    let mut info = SHELLEXECUTEINFOW {
        cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOASYNC,
        lpFile: PCWSTR(file.as_ptr()),
        lpParameters: PCWSTR(params.as_ptr()),
        nShow: SW_SHOWNORMAL.0,
        ..Default::default()
    };
    unsafe { ShellExecuteExW(&mut info) }
}

/// Does what `cli::forward_of` allows for this process's own command line: a lone link opened by itself (Windows
/// reports its own errors), or Explorer started with the parts of an `/idlist` line. False when it allows nothing:
/// nothing was started.
pub fn forward_command_line() -> bool {
    let cmdline = unsafe { windows::Win32::System::Environment::GetCommandLineW().to_string() }
        .unwrap_or_default();
    match crate::cli::forward_of(crate::cli::tail(&cmdline)) {
        Some(crate::cli::Forward::Link(link)) => drop(shell_open(HWND::default(), &link, "", "")),
        Some(crate::cli::Forward::Explorer(params)) => drop(run_explorer(&params)),
        None => return false,
    }
    true
}

/// ShellExecuteExW with the default verb, Windows' own prompts and errors left on; `file`, `params` and `dir` stay
/// three fields, no shell string is built. Waits until the launch is done (SEE_MASK_NOASYNC); COM must be initialized.
pub fn shell_open(owner: HWND, file: &str, params: &str, dir: &str) -> Result<()> {
    let (file, params, dir) = (
        HSTRING::from(file),
        HSTRING::from(params),
        HSTRING::from(dir),
    );
    let mut info = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOASYNC,
        hwnd: owner,
        lpFile: PCWSTR(file.as_ptr()),
        lpParameters: if params.is_empty() {
            PCWSTR::null()
        } else {
            PCWSTR(params.as_ptr())
        },
        lpDirectory: if dir.is_empty() {
            PCWSTR::null()
        } else {
            PCWSTR(dir.as_ptr())
        },
        nShow: SW_SHOWNORMAL.0,
        ..Default::default()
    };
    unsafe { ShellExecuteExW(&mut info) }
}

/// Starts `explorer.exe <params>` with CreateProcess, `params` passed verbatim (never ShellExecute, which would
/// loop back through App Paths).
pub fn run_explorer(params: &str) -> Result<()> {
    let exe = explorer_exe();
    let mut cmd: Vec<u16> = format!("\"{}\" {params}", exe.display())
        .encode_utf16()
        .chain(Some(0))
        .collect();
    let app = HSTRING::from(exe.as_os_str());
    let si = STARTUPINFOW {
        cb: size_of::<STARTUPINFOW>() as u32,
        ..Default::default()
    };
    let mut pi = PROCESS_INFORMATION::default();
    unsafe {
        CreateProcessW(
            &app,
            Some(PWSTR(cmd.as_mut_ptr())),
            None,
            None,
            false,
            PROCESS_CREATION_FLAGS(0),
            None,
            PCWSTR::null(),
            &si,
            &mut pi,
        )
        .map_err(|e| Error::new(E_FAIL, format!("cannot start {}: {e}", exe.display())))?;
        let _ = CloseHandle(pi.hProcess);
        let _ = CloseHandle(pi.hThread);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_name_that_would_add_explorer_arguments_is_refused() {
        for bad in [
            "C:\\a\" /e,C:\\Windows",
            "C:\\a\nb",
            "ms-msdt:/id x",
            "search-ms:query=x",
            "C:\\x.cmd::$DATA",
        ] {
            assert!(super::open_in_explorer(bad).is_err(), "{bad:?}");
        }
    }
}

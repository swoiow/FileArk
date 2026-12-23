//! One launcher for the terminal preference and every Open Terminal Here entry.
//! Resolve executables without consulting the folder being browsed. The
//! directory is process data (cwd or WT's escaped starting-directory option),
//! never a script or command to be evaluated by another shell.

use std::io;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::AsRawHandle;
use std::os::windows::process::CommandExt;
use std::path::{Component, Path, PathBuf, Prefix};
use std::process::Command;

use rexplorer_core::settings::TerminalKind;
use windows::Win32::Foundation::{
    ERROR_DIRECTORY,
    ERROR_FILE_NOT_FOUND,
    ERROR_NOT_SUPPORTED,
    HANDLE,
};
use windows::Win32::Globalization::{CSTR_EQUAL, CompareStringOrdinal};
use windows::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_TAG_INFO,
    FILE_FLAG_OPEN_REPARSE_POINT,
    FILE_READ_ATTRIBUTES,
    FileAttributeTagInfo,
    GetDriveTypeW,
    GetFileInformationByHandleEx,
};
use windows::Win32::System::SystemInformation::GetSystemDirectoryW;
use windows::Win32::System::WindowsProgramming::DRIVE_FIXED;
use windows::Win32::UI::Shell::{
    FOLDERID_LocalAppData,
    FOLDERID_ProgramFiles,
    FOLDERID_ProgramFilesX86,
    ShellExecuteW,
};
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
use windows::core::{HSTRING, w};

pub(crate) fn name(kind: TerminalKind) -> &'static str {
    match kind {
        TerminalKind::Auto => "Windows Terminal / CMD",
        TerminalKind::Bash => "Bash (Git/MSYS)",
        TerminalKind::PowerShell => "PowerShell",
        TerminalKind::Cmd => "CMD",
        TerminalKind::WindowsTerminal => "Windows Terminal",
    }
}

// Only Auto may try another terminal family.
fn choices(kind: TerminalKind) -> Vec<TerminalKind> {
    match kind {
        TerminalKind::Auto => vec![TerminalKind::WindowsTerminal, TerminalKind::Cmd],
        selected => vec![selected],
    }
}

fn local_drive(path: &Path) -> Option<u8> {
    if !path.is_absolute() {
        return None;
    }
    match path.components().next()? {
        Component::Prefix(prefix) => match prefix.kind() {
            Prefix::Disk(drive) | Prefix::VerbatimDisk(drive) => Some(drive),
            _ => None,
        },
        _ => None,
    }
}

fn fixed(path: &Path) -> bool {
    local_drive(path).is_some_and(|drive| {
        let root = HSTRING::from(format!("{}:\\", char::from(drive)));
        unsafe { GetDriveTypeW(&root) == DRIVE_FIXED }
    })
}

fn absolute_system() -> Option<PathBuf> {
    let mut buf = [0u16; 260];
    let n = unsafe { GetSystemDirectoryW(Some(&mut buf)) } as usize;
    if n == 0 || n >= buf.len() {
        return None;
    }
    Some(PathBuf::from(String::from_utf16_lossy(&buf[..n])))
}

#[derive(Default)]
struct Locations {
    system: Option<PathBuf>,
    programs: Vec<PathBuf>,
    local: Option<PathBuf>,
    path: Vec<PathBuf>,
}

impl Locations {
    fn read(elevated: bool) -> Self {
        let known = rexplorer_core::install::known_folder;
        let local = (!elevated).then(|| known(&FOLDERID_LocalAppData).ok()).flatten();
        // Elevated callers do not execute a user-controlled PATH or Store alias.
        let path = if elevated {
            Vec::new()
        } else {
            std::env::var_os("PATH")
                .map(|path| std::env::split_paths(&path).collect())
                .unwrap_or_default()
        };
        Self {
            system: absolute_system(),
            programs: [FOLDERID_ProgramFiles, FOLDERID_ProgramFilesX86]
                .iter()
                .filter_map(|id| known(id).ok())
                .collect(),
            local,
            path,
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Origin {
    // The canonical executable must remain under this OS-provided root.
    Known(PathBuf),
    // The absolute PATH directory is explicitly configured by the current user.
    Path,
    // The user's OS-provided WindowsApps directory; require a real app execution alias.
    Alias,
}

#[derive(Debug)]
struct Candidate {
    exe: PathBuf,
    origin: Origin,
}

fn known(root: &Path, relative: &str) -> Candidate {
    Candidate {
        exe: root.join(relative),
        origin: Origin::Known(root.to_owned()),
    }
}

fn candidates(kind: TerminalKind, locations: &Locations) -> Vec<Candidate> {
    let mut result = Vec::new();
    let add_paths = |result: &mut Vec<Candidate>, exe: &str| {
        result.extend(locations.path.iter().map(|dir| Candidate {
            exe: dir.join(exe),
            origin: Origin::Path,
        }));
    };
    match kind {
        TerminalKind::WindowsTerminal => {
            if let Some(local) = &locations.local {
                result.push(Candidate {
                    exe: local.join(r"Microsoft\WindowsApps\wt.exe"),
                    origin: Origin::Alias,
                });
            }
            add_paths(&mut result, "wt.exe");
        }
        TerminalKind::Bash => {
            result.extend(locations.programs.iter().map(|root| known(root, r"Git\bin\bash.exe")));
            if let Some(local) = &locations.local {
                result.push(known(local, r"Programs\Git\bin\bash.exe"));
            }
            add_paths(&mut result, "bash.exe");
        }
        TerminalKind::PowerShell => {
            result.extend(
                locations.programs.iter().map(|root| known(root, r"PowerShell\7\pwsh.exe")),
            );
            if let Some(local) = &locations.local {
                result.push(known(local, r"Programs\PowerShell\7\pwsh.exe"));
            }
            add_paths(&mut result, "pwsh.exe");
            if let Some(system) = &locations.system {
                result.push(known(system, r"WindowsPowerShell\v1.0\powershell.exe"));
            }
        }
        TerminalKind::Cmd => {
            if let Some(system) = &locations.system {
                result.push(known(system, "cmd.exe"));
            }
        }
        TerminalKind::Auto => {}
    }
    result
}

/// A PATH bash must be a native Git/MSYS2/Cygwin installation, not the old
/// WSL bash.exe launcher. Git's bin wrapper lives beside usr/bin, while an
/// actual MSYS/Cygwin binary has its runtime DLL in the same directory.
fn native_bash(exe: &Path) -> bool {
    let Some(bin) = exe.parent() else {
        return false;
    };
    ["msys-2.0.dll", "cygwin1.dll"].iter().any(|dll| bin.join(dll).is_file())
        || bin.parent().is_some_and(|root| root.join(r"usr\bin\msys-2.0.dll").is_file())
}

fn same_path(a: &Path, b: &Path) -> bool {
    let a: Vec<_> = a.as_os_str().encode_wide().collect();
    let b: Vec<_> = b.as_os_str().encode_wide().collect();
    unsafe { CompareStringOrdinal(&a, &b, true) == CSTR_EQUAL }
}

fn app_alias(path: &Path) -> bool {
    // An app execution alias is its own reparse tag, not an arbitrary
    // symlink or a user-planted executable named wt.exe.
    let Ok(file) = std::fs::File::options()
        .access_mode(FILE_READ_ATTRIBUTES.0)
        .share_mode(7)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0)
        .open(path)
    else {
        return false;
    };
    let mut info = FILE_ATTRIBUTE_TAG_INFO::default();
    (unsafe {
        GetFileInformationByHandleEx(
            HANDLE(file.as_raw_handle()),
            FileAttributeTagInfo,
            (&mut info as *mut FILE_ATTRIBUTE_TAG_INFO).cast(),
            std::mem::size_of::<FILE_ATTRIBUTE_TAG_INFO>() as u32,
        )
        .is_ok()
    }) && info.ReparseTag == 0x8000_001b // IO_REPARSE_TAG_APPEXECLINK
}

enum Executable {
    /// The resolved physical path, not the directory alias we just checked.
    Direct(PathBuf),
    /// Store activation must receive the app execution alias itself.
    Alias(PathBuf),
}

fn resolve(candidate: Candidate, kind: TerminalKind, cwd: &Path) -> Option<Executable> {
    // No bare name, relative directory, removable device or network search.
    if !fixed(&candidate.exe) {
        return None;
    }
    if candidate.origin == Origin::Alias {
        return app_alias(&candidate.exe).then_some(Executable::Alias(candidate.exe));
    }
    let exe = candidate.exe.canonicalize().ok()?;
    if !fixed(&exe) || !exe.is_file() {
        return None;
    }
    match &candidate.origin {
        Origin::Known(root) => {
            let root = root.canonicalize().ok()?;
            if !exe.starts_with(&root) {
                return None;
            }
        }
        Origin::Path => {
            // The PATH directory must not be the browsed one, even if
            // another spelling/junction led to the same directory.
            let parent = exe.parent()?;
            let path_parent = candidate.exe.parent()?.canonicalize().ok()?;
            if same_path(parent, cwd) || same_path(&path_parent, cwd) {
                return None;
            }
            if kind == TerminalKind::Bash && !native_bash(&exe) {
                return None;
            }
        }
        Origin::Alias => return None,
    }
    Some(Executable::Direct(exe))
}

/// WT separately parses unescaped semicolons as command delimiters. Escape
/// them before applying Win32 argument quoting (including trailing slashes).
/// Refuse control/quote input and environment-variable expansion syntax.
fn wt_params(dir: &str) -> Option<String> {
    if dir.chars().any(|c| c == '"' || c == '%' || c.is_control()) {
        return None;
    }
    Some(format!(
        "-d {}",
        rexplorer_core::crash::quote_arg(&dir.replace(';', "\\;"))
    ))
}

fn console_args(kind: TerminalKind, elevated: bool) -> &'static [&'static str] {
    match kind {
        TerminalKind::Bash if elevated => &["--noprofile", "--norc", "-i"],
        TerminalKind::Bash => &["--login", "-i"],
        TerminalKind::PowerShell if elevated => &["-NoLogo", "-NoProfile"],
        TerminalKind::PowerShell => &["-NoLogo"],
        // /D disables registry AutoRun commands.
        TerminalKind::Cmd => &["/D"],
        _ => &[],
    }
}

fn cmd_cwd_supported(dir: &Path) -> bool {
    // Refuse UNC and namespace prefixes which cmd.exe does not accept as a
    // current directory; it otherwise opens at its Windows directory.
    dir.is_absolute()
        && matches!(
            dir.components().next(),
            Some(Component::Prefix(p)) if matches!(p.kind(), Prefix::Disk(_))
        )
}

fn launch(kind: TerminalKind, exe: &Executable, dir: &Path, elevated: bool) -> io::Result<()> {
    if kind == TerminalKind::WindowsTerminal {
        let params = dir
            .to_str()
            .and_then(wt_params)
            .ok_or_else(|| io::Error::from_raw_os_error(ERROR_NOT_SUPPORTED.0 as i32))?;
        // A concrete WT executable can be started by its canonical
        // path. ShellExecute is necessary only for the OS app alias.
        let exe = match exe {
            Executable::Direct(exe) => {
                return Command::new(exe).raw_arg(params).current_dir(dir).spawn().map(|_| ());
            }
            Executable::Alias(exe) => exe,
        };
        let exe = HSTRING::from(exe.as_os_str());
        let params = HSTRING::from(params);
        let dir = HSTRING::from(dir.as_os_str());
        let result = unsafe { ShellExecuteW(None, w!("open"), &exe, &params, &dir, SW_SHOWNORMAL) };
        if result.0 as isize > 32 {
            return Ok(());
        }
        let code = result.0 as isize;
        return Err(if code > 0 {
            io::Error::from_raw_os_error(code as i32)
        } else {
            io::Error::from_raw_os_error(windows::Win32::Foundation::ERROR_GEN_FAILURE.0 as i32)
        });
    }
    if kind == TerminalKind::Cmd && !cmd_cwd_supported(dir) {
        return Err(io::Error::from_raw_os_error(ERROR_NOT_SUPPORTED.0 as i32));
    }
    let Executable::Direct(exe) = exe else {
        return Err(io::Error::from_raw_os_error(ERROR_NOT_SUPPORTED.0 as i32));
    };
    let mut command = Command::new(exe);
    command
        .args(console_args(kind, elevated))
        .current_dir(dir)
        .creation_flags(0x0000_0010); // CREATE_NEW_CONSOLE
    if kind == TerminalKind::Bash {
        // Git/MSYS/Cygwin's login profile would otherwise cd to $HOME.
        command.env("CHERE_INVOKING", "1");
    }
    command.spawn().map(|_| ())
}

pub(crate) fn open(dir: &Path, preference: TerminalKind) -> io::Result<()> {
    if !dir.is_absolute() || !dir.is_dir() {
        return Err(io::Error::from_raw_os_error(ERROR_DIRECTORY.0 as i32));
    }
    let cwd = dir.canonicalize()?;
    let elevated = rexplorer_core::elevation::is_elevated();
    let locations = Locations::read(elevated);
    let mut failure = io::Error::from_raw_os_error(ERROR_FILE_NOT_FOUND.0 as i32);
    for kind in choices(preference) {
        if kind == TerminalKind::Cmd && !cmd_cwd_supported(dir) {
            failure = io::Error::from_raw_os_error(ERROR_NOT_SUPPORTED.0 as i32);
            continue;
        }
        for candidate in candidates(kind, &locations) {
            if let Some(exe) = resolve(candidate, kind, &cwd) {
                match launch(kind, &exe, dir, elevated) {
                    Ok(()) => return Ok(()),
                    Err(error) => failure = error,
                }
            }
        }
    }
    Err(failure)
}

#[cfg(test)]
#[path = "terminal_tests.rs"]
mod tests;

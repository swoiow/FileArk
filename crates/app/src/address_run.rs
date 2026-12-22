//! Enter in the address box on text that names no folder: start a program by its name (App Paths, then PATH), open a
//! file by its path, or open a web, mail or settings link.
//!
//! Security: this starts things, so it has one way in, `run_typed`, with one caller (the Enter key of the address box,
//! main.rs `CMD_ENTER`; a test counts the callers). Nothing from the command line, the session, bookmarks, a forwarded
//! payload, a drop or the palette may reach it. The program search looks in App Paths and PATH only, never in the
//! folder shown for being shown, so a `cmd.exe` planted in a folder is not what `cmd` starts; a relative path to a file
//! that runs code is never opened. The file,
//! the parameters and the directory go to ShellExecuteExW as separate fields: no shell string is built.

use std::path::{Path, PathBuf};

use super::*;

/// What a name without an extension of its own may mean, in the order Windows tries them.
const PROGRAM_EXTS: [&str; 4] = ["exe", "com", "bat", "cmd"];

/// The extensions Windows treats as high risk (its Attachment Manager list, with the script hosts, the app packages and
/// the disk images that mount and autorun): opening one of these starts code, so a relative path to one is never opened
/// from here. Windows' own `AssocIsDangerous` is asked too (`World::dangerous`); either one refuses.
const RUNS_CODE: &[&str] = &[
    "ade",
    "adp",
    "app",
    "appinstaller",
    "application",
    "appref-ms",
    "appx",
    "appxbundle",
    "asp",
    "bas",
    "bat",
    "cer",
    "chm",
    "cmd",
    "cnt",
    "com",
    "cpl",
    "crt",
    "csh",
    "der",
    "diagcab",
    "exe",
    "fxp",
    "gadget",
    "grp",
    "hlp",
    "hpj",
    "hta",
    "img",
    "inf",
    "ins",
    "iso",
    "isp",
    "its",
    "jar",
    "jnlp",
    "js",
    "jse",
    "ksh",
    "library-ms",
    "lnk",
    "mad",
    "maf",
    "mag",
    "mam",
    "maq",
    "mar",
    "mas",
    "mat",
    "mau",
    "mav",
    "maw",
    "mcf",
    "mda",
    "mdb",
    "mde",
    "mdt",
    "mdw",
    "mdz",
    "msc",
    "msh",
    "msh1",
    "msh1xml",
    "msh2",
    "msh2xml",
    "mshxml",
    "msi",
    "msix",
    "msixbundle",
    "msp",
    "mst",
    "ops",
    "osd",
    "pcd",
    "pif",
    "plg",
    "prf",
    "prg",
    "ps1",
    "ps1xml",
    "ps2",
    "ps2xml",
    "psc1",
    "psc2",
    "psm1",
    "pst",
    "py",
    "pyw",
    "reg",
    "scf",
    "scr",
    "sct",
    "searchconnector-ms",
    "settingcontent-ms",
    "shs",
    "url",
    "vb",
    "vbe",
    "vbp",
    "vbs",
    "vhd",
    "vhdx",
    "vsmacros",
    "vsw",
    "website",
    "ws",
    "wsc",
    "wsf",
    "wsh",
    "xll",
    "xnk",
];

/// The desktop's own places and the known folders, by their English names and their `shell:` names: typing one of
/// these names (in English or in Windows' language) opens the place, as in Explorer.
const PLACES: [(&str, &str); 12] = [
    ("This PC", "shell:MyComputerFolder"),
    ("Network", "shell:NetworkPlacesFolder"),
    ("Control Panel", "shell:ControlPanelFolder"),
    ("Recycle Bin", "shell:RecycleBinFolder"),
    ("Home", settings::HOME_START),
    ("Libraries", "shell:Libraries"),
    ("Desktop", "shell:Desktop"),
    ("Documents", "shell:Personal"),
    ("Downloads", "shell:Downloads"),
    ("Music", "shell:My Music"),
    ("Pictures", "shell:My Pictures"),
    ("Videos", "shell:My Video"),
];

/// The things `classify` can make of the typed text.
#[derive(Debug, PartialEq)]
enum Typed {
    /// Not ours: the navigation takes it, as it always did (it opens the place, or says it cannot).
    Go,
    Link(String),
    File(PathBuf),
    Program {
        exe: PathBuf,
        args: String,
    },
    /// A place for the navigation: a folder by its path, or one typed by its shown name as its `shell:` name.
    Place(String),
}

/// What `classify` asks of the machine, so the rules can be tested without one.
trait World {
    /// A folder, or a file the app browses as one: a .zip the shell opens as a folder, a .rar (archive_view).
    fn is_dir(&self, p: &Path) -> bool;
    fn is_file(&self, p: &Path) -> bool;
    /// A network path or a mapped network drive: never touched from here.
    fn is_remote(&self, p: &Path) -> bool;
    /// The path registered for program `name` (`notepad.exe`) under App Paths.
    fn app_path(&self, name: &str) -> Option<PathBuf>;
    fn path_dirs(&self) -> Vec<PathBuf>;
    /// Windows' own verdict on extension `ext` (lowercase, no dot): AssocIsDangerous.
    fn dangerous(&self, ext: &str) -> bool;
    /// The `shell:` name of the place `text` names (`PLACES`, in English or as Windows shows it), if any.
    fn place(&self, text: &str) -> Option<String>;
    /// The long form of a path given with 8.3 names (`EVIL~1.SET` for `evil.settingcontent-ms`), if it exists.
    fn long_path(&self, p: &Path) -> Option<PathBuf>;
}

fn ext_of(p: &Path) -> String {
    p.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default()
}

fn runs_code(p: &Path, w: &dyn World) -> bool {
    let ext = ext_of(p);
    RUNS_CODE.contains(&ext.as_str()) || (!ext.is_empty() && w.dangerous(&ext))
}

/// `X:\...` (or `X:\` alone): a path on a drive letter, the only absolute kind started from here.
fn is_drive_path(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && (b[2] == b'\\' || b[2] == b'/')
}

/// `http:`... links: one of the schemes of `cli::LINKS`, something after it, and no space or control character.
fn link(text: &str) -> Option<String> {
    let lower = text.to_ascii_lowercase();
    let ok = rexplorer_core::cli::LINKS.iter().any(|s| {
        lower
            .strip_prefix(s)
            .and_then(|r| r.strip_prefix(':'))
            .is_some_and(|rest| !rest.is_empty())
    });
    (ok && !text.chars().any(|c| c.is_whitespace() || c.is_control())).then(|| text.to_string())
}

/// `scheme:...` (two letters or more before the colon, so not a drive), a UNC or rooted path, a `shell:` or `::{}` name:
/// places for the navigation, which never come here.
fn elsewhere(text: &str) -> bool {
    let scheme = text
        .split(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '+' | '.' | '-')))
        .next()
        .unwrap_or("");
    text.starts_with(['\\', '/'])
        || text.starts_with("::")
        || (scheme.len() >= 2 && text[scheme.len()..].starts_with(':'))
}

/// A name Windows would open under another name: a part ending in a dot or a space (`x.cmd.`, `"x.cmd "`), which
/// Windows drops, so the extension judged would not be the one opened.
fn renamed_by_windows(p: &str) -> bool {
    p.split(['\\', '/'])
        .any(|part| !matches!(part, "" | "." | "..") && part.ends_with(['.', ' ']))
}

/// The first word of `text` (a quoted one runs to its closing quote) and what follows it, trimmed.
fn split_first(text: &str) -> Option<(String, &str)> {
    if let Some(rest) = text.strip_prefix('"') {
        let end = rest.find('"')?;
        return Some((rest[..end].to_string(), rest[end + 1..].trim()));
    }
    let end = text.find(char::is_whitespace).unwrap_or(text.len());
    Some((text[..end].to_string(), text[end..].trim()))
}

/// A program name Windows resolves itself: letters, digits and `._+-`, no folder in it.
fn is_bare(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && !name.starts_with('.')
        && !name.ends_with('.')
        && name.chars().all(|c| c.is_alphanumeric() || matches!(c, '.' | '_' | '+' | '-'))
}

/// The file names to try for program `name`: itself when it has a program extension, else with each added.
fn candidates(name: &str) -> Vec<String> {
    let has = Path::new(name)
        .extension()
        .is_some_and(|e| PROGRAM_EXTS.contains(&e.to_string_lossy().to_lowercase().as_str()));
    if has {
        vec![name.to_string()]
    } else {
        PROGRAM_EXTS.iter().map(|e| format!("{name}.{e}")).collect()
    }
}

/// The program Windows finds for `name`: its App Paths entry, then the folders of PATH, which are trusted as Windows
/// trusts them (the folder shown is searched only when PATH names it). Never a folder that is not an absolute drive
/// path (`.`, relative entries), never a network one.
fn find_program(name: &str, w: &dyn World) -> Option<PathBuf> {
    let exe = if Path::new(name).extension().is_some_and(|e| e.eq_ignore_ascii_case("exe")) {
        name.to_string()
    } else {
        format!("{name}.exe")
    };
    if let Some(p) = w
        .app_path(&exe)
        .filter(|p| is_drive_path(&p.to_string_lossy()) && !w.is_remote(p) && w.is_file(p))
    {
        return Some(p);
    }
    let names = candidates(name);
    w.path_dirs()
        .into_iter()
        .filter(|d| is_drive_path(&d.to_string_lossy()) && !w.is_remote(d))
        .find_map(|d| names.iter().map(|n| d.join(n)).find(|p| w.is_file(p)))
}

/// What Enter on `text` (trimmed, `%VARS%` expanded) means, `cwd` being the file system folder shown, if any.
fn classify(text: &str, cwd: Option<&Path>, w: &dyn World) -> Typed {
    let text = text.trim();
    if text.is_empty() || text.len() > 2048 || text.chars().any(char::is_control) {
        return Typed::Go;
    }
    if let Some(url) = link(text) {
        return Typed::Link(url);
    }
    if elsewhere(text) && !is_drive_path(text) {
        return Typed::Go;
    }
    let cwd = cwd.filter(|c| is_drive_path(&c.to_string_lossy()) && !w.is_remote(c));
    let Some((first, args)) = split_first(text) else {
        return Typed::Go;
    };
    // The whole text as a path: a drive path, or a name below the folder shown (nothing with a `:` or a wildcard).
    let whole = text.strip_prefix('"').and_then(|t| t.strip_suffix('"')).unwrap_or(text);
    // Not a name Windows reads otherwise: no stream (`x.txt:y.cmd`, `x.cmd::$DATA`), no trailing dot or space.
    let target = match whole {
        s if s.chars().any(|c| matches!(c, '<' | '>' | '|' | '?' | '*' | '"'))
            || renamed_by_windows(s) =>
        {
            None
        }
        s if is_drive_path(s) && !s[2..].contains(':') => Some((PathBuf::from(s), true)),
        s if s.contains(':') => None,
        s => cwd.map(|c| (c.join(s), false)),
    };
    // An 8.3 name keeps only three letters of the extension: the long name is the one judged.
    let target = target
        .filter(|(p, _)| !w.is_remote(p))
        .map(|(p, abs)| (w.long_path(&p).unwrap_or(p), abs));
    // A folder wins over a program or a file of the same name: the navigation gets its path, not the text.
    if let Some((p, _)) = target.as_ref().filter(|(p, _)| w.is_dir(p)) {
        return Typed::Place(p.to_string_lossy().into_owned());
    }
    // Then a place by its shown name ("Control Panel" is not `control` with the argument "Panel").
    if let Some(place) = w.place(text) {
        return Typed::Place(place);
    }
    if is_bare(&first)
        && let Some(exe) = find_program(&first, w)
    {
        return Typed::Program {
            exe,
            args: args.to_string(),
        };
    }
    if let Some((p, absolute)) = target
        && w.is_file(&p)
        // No extension: Windows may start a `tool.exe` planted beside `tool` instead.
        && (absolute || !(ext_of(&p).is_empty() || runs_code(&p, w)))
    {
        return Typed::File(p);
    }
    // A program by its full path, with arguments (without them the whole text above is the file).
    let exe = PathBuf::from(&first);
    if is_drive_path(&first)
        && !args.is_empty()
        && !w.is_remote(&exe)
        && w.is_file(&exe)
        && runs_code(&exe, w)
    {
        return Typed::Program {
            exe,
            args: args.to_string(),
        };
    }
    Typed::Go
}

struct Real;

impl World for Real {
    // A local path only (the caller leaves network ones out): the shell is asked about a file on this thread.
    fn is_dir(&self, p: &Path) -> bool {
        std::fs::metadata(p).is_ok_and(|m| m.is_dir())
            || (self.is_file(p)
                && (rexplorer_core::archive::is_rar(p)
                    || ShellFolder::parse(&p.to_string_lossy()).is_ok()))
    }

    // A Store alias (wt.exe) is a reparse point `metadata` cannot follow: it exists for `symlink_metadata`.
    fn is_file(&self, p: &Path) -> bool {
        std::fs::symlink_metadata(p).is_ok_and(|m| !m.is_dir())
    }

    fn is_remote(&self, p: &Path) -> bool {
        ui::is_remote(&p.to_string_lossy())
    }

    fn app_path(&self, name: &str) -> Option<PathBuf> {
        use windows::Win32::System::Registry::{RRF_RT_REG_EXPAND_SZ, RRF_RT_REG_SZ, RegGetValueW};
        let key = HSTRING::from(format!(
            r"SOFTWARE\Microsoft\Windows\CurrentVersion\App Paths\{name}"
        ));
        app_path_roots(rexplorer_core::elevation::is_elevated())
            .iter()
            .find_map(|&root| {
                let mut buf = vec![0u16; 1024];
                let mut cb = (buf.len() * 2) as u32;
                let flags = RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ;
                unsafe {
                    RegGetValueW(
                        root,
                        &key,
                        PCWSTR::null(),
                        flags,
                        None,
                        Some(buf.as_mut_ptr().cast()),
                        Some(&mut cb),
                    )
                }
                .ok()
                .ok()?;
                let s = String::from_utf16_lossy(
                    &buf[..buf.iter().position(|&c| c == 0).unwrap_or(buf.len())],
                );
                Some(PathBuf::from(s.trim().trim_matches('"')))
            })
    }

    fn path_dirs(&self) -> Vec<PathBuf> {
        std::env::var_os("PATH")
            .map(|p| std::env::split_paths(&p).collect())
            .unwrap_or_default()
    }

    fn dangerous(&self, ext: &str) -> bool {
        unsafe { windows::Win32::UI::Shell::AssocIsDangerous(&HSTRING::from(format!(".{ext}"))) }
            .as_bool()
    }

    // Names only: the places are resolved in the namespace (nav::shown_name), nothing is listed or reached on a network.
    fn place(&self, text: &str) -> Option<String> {
        let text = text.to_lowercase();
        PLACES
            .iter()
            .find(|(english, shell)| {
                english.to_lowercase() == text || nav::shown_name(shell).to_lowercase() == text
            })
            .map(|(_, shell)| shell.to_string())
    }

    fn long_path(&self, p: &Path) -> Option<PathBuf> {
        use windows::Win32::Storage::FileSystem::GetLongPathNameW;
        let wide = HSTRING::from(p.as_os_str());
        let mut buf = vec![0u16; 32768];
        let n = unsafe { GetLongPathNameW(&wide, Some(&mut buf)) } as usize;
        (n > 0 && n < buf.len()).then(|| PathBuf::from(String::from_utf16_lossy(&buf[..n])))
    }
}

/// Where App Paths are read: an elevated window does not take a program from HKEY_CURRENT_USER, which any program of
/// the user can write.
fn app_path_roots(elevated: bool) -> &'static [windows::Win32::System::Registry::HKEY] {
    use windows::Win32::System::Registry::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE};
    if elevated {
        &[HKEY_LOCAL_MACHINE]
    } else {
        &[HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE]
    }
}

/// `fallback::shell_open` on a worker (a Store alias can take a while).
fn start(hwnd: HWND, file: String, params: String, dir: String) {
    let owner = hwnd.0 as isize;
    std::thread::spawn(move || {
        let _com = ComInit::sta();
        let _ =
            rexplorer_core::fallback::shell_open(HWND(owner as *mut c_void), &file, &params, &dir);
    });
}

/// The file system folder the active tab shows (a drive path, not a share): where relative names are looked for.
unsafe fn folder_shown(app: *mut App) -> Option<PathBuf> {
    let p = match nav::source(app)? {
        Source::Shell(l) => l.folder.parsing_name.clone(),
        Source::Search(s) => s.root_parsing.clone(),
        _ => return None,
    };
    // A real folder only: inside a .zip the profile folder is the start folder instead.
    (is_drive_path(&p) && !ui::is_remote(&p) && Path::new(&p).is_dir()).then(|| PathBuf::from(p))
}

/// Enter in the address box on `text` (expanded): starts what it names (or goes to the place it names by its shown
/// name) and returns true, or false when it is for the navigation. THE ONLY CALLER IS `CMD_ENTER` in main.rs.
pub(crate) unsafe fn run_typed(app: *mut App, text: &str) -> bool {
    let cwd = folder_shown(app);
    let start_dir = || {
        cwd.clone()
            .map(|c| c.to_string_lossy().into_owned())
            .or_else(|| panes::known_folder(&windows::Win32::UI::Shell::FOLDERID_Profile))
            .unwrap_or_default()
    };
    let hwnd = (*app).hwnd;
    match classify(text, cwd.as_deref(), &Real) {
        Typed::Go => return false,
        Typed::Link(url) => start(hwnd, url, String::new(), String::new()),
        Typed::File(p) => start(
            hwnd,
            p.to_string_lossy().into_owned(),
            String::new(),
            start_dir(),
        ),
        Typed::Program { exe, args } => {
            start(hwnd, exe.to_string_lossy().into_owned(), args, start_dir())
        }
        Typed::Place(name) => go(app, nav::Target::Name(name), nav::History::Push),
    }
    true
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;

    /// A path as one comparable text: lowercase, `\`, `.` and `..` folded away, no trailing `\`.
    fn clean(p: &Path) -> String {
        let s = p.to_string_lossy().to_lowercase().replace('/', "\\");
        let mut out: Vec<&str> = Vec::new();
        for part in s.split('\\') {
            match part {
                "" | "." => {}
                ".." => {
                    if out.len() > 1 {
                        out.pop();
                    }
                }
                // Windows drops a trailing dot or space from a name.
                p => out.push(p.trim_end_matches(['.', ' '])),
            }
        }
        out.join("\\")
    }

    /// A machine of lowercase paths: folders, files, App Paths and PATH.
    #[derive(Default)]
    struct Fake {
        dirs: HashSet<String>,
        files: HashSet<String>,
        remote: &'static str,
        apps: Vec<(&'static str, &'static str)>,
        path: Vec<&'static str>,
        /// Extensions AssocIsDangerous names.
        risky: Vec<&'static str>,
        /// Lowercase shown names of places, with their `shell:` names.
        places: Vec<(&'static str, &'static str)>,
        /// 8.3 paths with their long forms.
        longs: Vec<(&'static str, &'static str)>,
    }

    impl World for Fake {
        fn is_dir(&self, p: &Path) -> bool {
            self.dirs.contains(&clean(p))
        }
        fn is_file(&self, p: &Path) -> bool {
            self.files.contains(&clean(p))
        }
        fn is_remote(&self, p: &Path) -> bool {
            !self.remote.is_empty() && clean(p).starts_with(self.remote)
        }
        fn app_path(&self, name: &str) -> Option<PathBuf> {
            self.apps.iter().find(|a| a.0 == name).map(|a| PathBuf::from(a.1))
        }
        fn path_dirs(&self) -> Vec<PathBuf> {
            self.path.iter().map(PathBuf::from).collect()
        }
        fn dangerous(&self, ext: &str) -> bool {
            self.risky.contains(&ext)
        }
        fn place(&self, text: &str) -> Option<String> {
            self.places.iter().find(|p| p.0 == text.to_lowercase()).map(|p| p.1.to_string())
        }
        fn long_path(&self, p: &Path) -> Option<PathBuf> {
            self.longs
                .iter()
                .find(|l| clean(Path::new(l.0)) == clean(p))
                .map(|l| PathBuf::from(l.1))
        }
    }

    fn world() -> Fake {
        let set = |v: &[&str]| v.iter().map(|s| s.to_lowercase()).collect();
        Fake {
            dirs: set(&[r"c:\work", r"c:\windows\system32"]),
            files: set(&[
                r"c:\windows\system32\cmd.exe",
                r"c:\windows\system32\control.exe",
                r"c:\windows\system32\notepad.exe",
                r"c:\work\cmd.exe",
                r"c:\work\evil.exe",
                r"c:\work\sub\evil.bat",
                r"c:\work\a b.txt",
                r"c:\work\notes.txt",
                r"c:\work\setup.msi",
                r"c:\tools\app.exe",
                r"c:\tools\x.dll",
            ]),
            apps: vec![("app.exe", r"C:\Tools\app.exe")],
            // The folder shown is not on PATH.
            path: vec![r"C:\Windows\System32"],
            places: vec![
                ("this pc", "shell:MyComputerFolder"),
                ("control panel", "shell:ControlPanelFolder"),
                ("documents", "shell:Personal"),
                ("este equipo", "shell:MyComputerFolder"),
            ],
            ..Default::default()
        }
    }

    const CWD: &str = r"C:\Work";

    fn run(text: &str) -> Typed {
        classify(text, Some(Path::new(CWD)), &world())
    }

    fn exe(p: &str) -> PathBuf {
        PathBuf::from(p)
    }

    #[test]
    fn a_program_name_resolves_through_app_paths_then_path_with_its_arguments() {
        assert_eq!(
            run("notepad"),
            Typed::Program {
                exe: exe(r"C:\Windows\System32\notepad.exe"),
                args: String::new()
            }
        );
        assert_eq!(
            run("cmd /k dir"),
            Typed::Program {
                exe: exe(r"C:\Windows\System32\cmd.exe"),
                args: "/k dir".into()
            }
        );
        assert_eq!(
            run("app"),
            Typed::Program {
                exe: exe(r"C:\Tools\app.exe"),
                args: String::new()
            },
            "App Paths: a program that is not on PATH"
        );
        assert_eq!(
            run(r#""notepad" "a b.txt""#),
            Typed::Program {
                exe: exe(r"C:\Windows\System32\notepad.exe"),
                args: r#""a b.txt""#.into()
            }
        );
    }

    #[test]
    fn the_folder_shown_is_never_searched_for_being_shown() {
        // cmd.exe is planted in the folder shown, which is not on PATH: `cmd` is System32's, `evil` is nothing.
        assert_eq!(
            run("cmd"),
            Typed::Program {
                exe: exe(r"C:\Windows\System32\cmd.exe"),
                args: String::new()
            }
        );
        assert_eq!(
            run("cmd.exe"),
            Typed::Program {
                exe: exe(r"C:\Windows\System32\cmd.exe"),
                args: String::new()
            }
        );
        assert_eq!(run("evil"), Typed::Go);
        // A relative PATH entry or "." is not the folder shown either.
        for dir in ["", ".", "work", r".\"] {
            let mut w = world();
            w.path = vec![dir];
            assert_eq!(
                classify("evil", Some(Path::new(CWD)), &w),
                Typed::Go,
                "{dir:?}"
            );
        }
    }

    #[test]
    fn a_folder_on_path_is_searched_also_while_it_is_shown() {
        // Windows trusts PATH: looking at System32 does not hide System32's programs.
        let sys = Path::new(r"C:\Windows\System32");
        assert_eq!(
            classify("cmd", Some(sys), &world()),
            Typed::Program {
                exe: exe(r"C:\Windows\System32\cmd.exe"),
                args: String::new()
            }
        );
        let mut w = world();
        w.apps = vec![("notepad.exe", r"C:\Windows\System32\notepad.exe")];
        assert_eq!(
            classify("notepad", Some(sys), &w),
            Typed::Program {
                exe: exe(r"C:\Windows\System32\notepad.exe"),
                args: String::new()
            },
            "App Paths too"
        );
    }

    #[test]
    fn an_elevated_window_reads_app_paths_of_the_machine_only() {
        use windows::Win32::System::Registry::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE};
        assert_eq!(app_path_roots(true), &[HKEY_LOCAL_MACHINE]);
        assert_eq!(
            app_path_roots(false),
            &[HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE]
        );
    }

    #[test]
    fn a_place_typed_by_its_shown_name_opens_the_place() {
        assert_eq!(
            run("Control Panel"),
            Typed::Place("shell:ControlPanelFolder".into()),
            "not control.exe with the argument Panel"
        );
        assert_eq!(
            run("this pc"),
            Typed::Place("shell:MyComputerFolder".into())
        );
        assert_eq!(
            run("Este equipo"),
            Typed::Place("shell:MyComputerFolder".into()),
            "in Windows' language"
        );
        let mut w = world();
        w.dirs.insert(r"c:\work\documents".into());
        assert_eq!(
            classify("Documents", Some(Path::new(CWD)), &w),
            Typed::Place(r"C:\Work\Documents".into()),
            "a folder of that name in the folder shown wins"
        );
        // The real names: English, and the one Windows shows.
        assert_eq!(
            Real.place("RECYCLE BIN"),
            Some("shell:RecycleBinFolder".into())
        );
        assert_eq!(
            Real.place(&nav::shown_name("shell:MyComputerFolder")),
            Some("shell:MyComputerFolder".into())
        );
        assert_eq!(Real.place("Control"), None);
    }

    #[test]
    fn a_relative_path_to_a_script_package_or_disk_image_is_refused() {
        let mut w = world();
        for f in [
            "a.vbs",
            "a.wsf",
            "a.psm1",
            "a.msix",
            "a.appinstaller",
            "a.settingcontent-ms",
            "a.library-ms",
            "a.iso",
            "a.vhdx",
            "a.xll",
            "a.odd",
        ] {
            w.files.insert(format!(r"c:\work\{f}"));
        }
        for t in [
            "a.vbs",
            "a.wsf",
            "a.psm1",
            "a.msix",
            "a.appinstaller",
            "a.settingcontent-ms",
            "a.library-ms",
            "a.iso",
            "a.vhdx",
            "a.xll",
        ] {
            assert_eq!(classify(t, Some(Path::new(CWD)), &w), Typed::Go, "{t}");
        }
        assert_eq!(
            classify("a.odd", Some(Path::new(CWD)), &w),
            Typed::File(exe(r"C:\Work\a.odd"))
        );
        // An extension Windows itself calls dangerous is refused as well.
        w.risky = vec!["odd"];
        assert_eq!(classify("a.odd", Some(Path::new(CWD)), &w), Typed::Go);
        assert!(
            Real.dangerous("exe") && !Real.dangerous("txt"),
            "AssocIsDangerous answers"
        );
    }

    #[test]
    fn a_relative_path_to_something_that_runs_is_refused() {
        for t in [
            r".\evil.exe",
            "evil.exe",
            r"sub\evil.bat",
            r"..\work\evil.exe",
            "setup.msi",
            "evil.exe /s",
        ] {
            assert_eq!(run(t), Typed::Go, "{t}");
        }
        // The same file by its full path is what the user asked for, as in Explorer.
        assert_eq!(
            run(r"C:\Work\evil.exe"),
            Typed::File(exe(r"C:\Work\evil.exe"))
        );
        assert_eq!(
            run(r#""C:\Work\evil.exe" /s"#),
            Typed::Program {
                exe: exe(r"C:\Work\evil.exe"),
                args: "/s".into()
            }
        );
    }

    #[test]
    fn a_relative_name_without_an_extension_opens_nothing() {
        let mut w = world();
        w.files.extend([r"c:\work\tool".to_string(), r"c:\work\tool.exe".to_string()]);
        for text in ["tool", "\"tool\"", r".\tool"] {
            assert_eq!(
                classify(text, Some(Path::new(CWD)), &w),
                Typed::Go,
                "{text}: Windows may start the tool.exe beside it"
            );
        }
        assert_eq!(
            classify(r"C:\Work\tool", Some(Path::new(CWD)), &w),
            Typed::File(exe(r"C:\Work\tool")),
            "named in full"
        );
    }

    #[test]
    fn a_name_windows_reads_otherwise_is_judged_as_windows_opens_it() {
        let mut w = world();
        w.files.insert(r"c:\work\x.cmd".into());
        w.files.insert(r"c:\work\x.txt".into());
        w.files.insert(r"c:\work\evil.settingcontent-ms".into());
        w.longs = vec![
            (r"C:\Work\EVIL~1.SET", r"C:\Work\evil.settingcontent-ms"),
            (r"C:\Work\NOTES~1.TXT", r"C:\Work\notes.txt"),
        ];
        // Windows drops a trailing dot or space, reads a stream of the file, and keeps three letters of an 8.3 name.
        for t in [
            "x.cmd.",
            "x.cmd..",
            r#""x.cmd ""#,
            r#""x.cmd .""#,
            r"sub\..\x.cmd.",
            "x.txt:y.cmd",
            "x.cmd::$DATA",
            "EVIL~1.CMD",
            "EVIL~1.SET",
            r"C:\Work\x.cmd::$DATA",
            r"C:\Work\x.txt:y.cmd",
        ] {
            assert_eq!(classify(t, Some(Path::new(CWD)), &w), Typed::Go, "{t}");
        }
        assert_eq!(
            classify("NOTES~1.TXT", Some(Path::new(CWD)), &w),
            Typed::File(exe(r"C:\Work\notes.txt")),
            "a data file by its short name"
        );
        assert_eq!(
            Real.long_path(Path::new(r"C:\PROGRA~1")),
            Some(PathBuf::from(r"C:\Program Files"))
        );
    }

    #[test]
    fn a_data_file_opens_by_a_full_or_relative_path() {
        assert_eq!(run("notes.txt"), Typed::File(exe(r"C:\Work\notes.txt")));
        assert_eq!(
            run("a b.txt"),
            Typed::File(exe(r"C:\Work\a b.txt")),
            "spaces stay in the name"
        );
        assert_eq!(run(r#""a b.txt""#), Typed::File(exe(r"C:\Work\a b.txt")));
        assert_eq!(
            run(r"C:\Work\a b.txt"),
            Typed::File(exe(r"C:\Work\a b.txt"))
        );
        assert_eq!(run("missing.txt"), Typed::Go);
        assert_eq!(
            classify("notes.txt", None, &world()),
            Typed::Go,
            "no file system folder to look in"
        );
    }

    #[test]
    fn a_folder_wins_over_a_program_or_a_file_of_the_same_name() {
        assert_eq!(
            run("cmd"),
            Typed::Program {
                exe: exe(r"C:\Windows\System32\cmd.exe"),
                args: String::new()
            },
            "no folder named so: the program"
        );
        let mut w = world();
        w.dirs.insert(r"c:\work\notepad".into());
        assert_eq!(
            classify("notepad", Some(Path::new(CWD)), &w),
            Typed::Place(r"C:\Work\notepad".into()),
            "a folder `notepad` in the folder shown"
        );
        // `cmd` is a folder in C:\Work: it wins over System32's cmd.exe, and the navigation gets its path.
        let mut w = world();
        w.dirs.insert(r"c:\work\cmd".into());
        assert_eq!(
            classify("cmd", Some(Path::new(CWD)), &w),
            Typed::Place(r"C:\Work\cmd".into())
        );
        assert_eq!(
            classify(r"C:\Windows\System32", Some(Path::new(CWD)), &w),
            Typed::Place(r"C:\Windows\System32".into())
        );
        // A file the app browses as a folder (a .zip, a .rar) is browsed, not opened in another program.
        w.dirs.insert(r"c:\work\a.zip".into());
        assert_eq!(
            classify("a.zip", Some(Path::new(CWD)), &w),
            Typed::Place(r"C:\Work\a.zip".into())
        );
        assert_eq!(
            classify(r"C:\Work\a.zip", Some(Path::new(CWD)), &w),
            Typed::Place(r"C:\Work\a.zip".into())
        );
    }

    #[test]
    fn a_zip_or_a_rar_is_a_folder_to_the_real_world() {
        let _com = ComInit::sta();
        let dir = std::env::temp_dir().join(format!("rexplorer-typed-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // An empty ZIP: its end-of-central-directory record alone.
        let mut eocd = vec![0x50, 0x4b, 0x05, 0x06];
        eocd.extend([0u8; 18]);
        std::fs::write(dir.join("a.zip"), &eocd).unwrap();
        std::fs::write(dir.join("b.rar"), b"Rar!\x1a\x07\x01\x00").unwrap();
        std::fs::write(dir.join("c.txt"), b"x").unwrap();
        assert!(
            Real.is_dir(&dir.join("a.zip")) && Real.is_dir(&dir.join("b.rar")) && Real.is_dir(&dir)
        );
        assert!(!Real.is_dir(&dir.join("c.txt")));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn only_four_link_schemes_open() {
        for t in [
            "http://example.com/a?b=1",
            "HTTPS://example.com",
            "mailto:me@example.com",
            "ms-settings:network",
        ] {
            assert_eq!(run(t), Typed::Link(t.to_string()), "{t}");
        }
        for t in [
            "file:///C:/Windows/System32/calc.exe",
            "javascript:alert(1)",
            "ftp://host/x",
            "ms-msdt:/id PCWDiagnostic",
            "search-ms:query=x",
            "calculator:",
            "vbscript:x",
            "data:text/html,x",
            "http:",
            "https://a b",
            "mailto:",
            "ms-settings:",
        ] {
            assert_eq!(run(t), Typed::Go, "{t}");
        }
    }

    #[test]
    fn network_shell_and_rooted_names_stay_with_the_navigation() {
        for t in [
            r"\\server\share\a.txt",
            r"\\?\C:\Work\notes.txt",
            r"\Work\notes.txt",
            "/work",
            "shell:Downloads",
            "::{20D04FE0-3AEA-1069-A2D8-08002B30309D}",
            "ftp://u:p@h/",
            "C:notes.txt",
        ] {
            assert_eq!(run(t), Typed::Go, "{t}");
        }
        let mut w = world();
        w.remote = r"z:\";
        w.files.insert(r"z:\a.txt".into());
        assert_eq!(
            classify(r"Z:\a.txt", Some(Path::new(CWD)), &w),
            Typed::Go,
            "a mapped network drive is not touched"
        );
        w.files.insert(r"z:\work\notes.txt".into());
        assert_eq!(
            classify("notes.txt", Some(Path::new(r"Z:\Work")), &w),
            Typed::Go,
            "nor is a relative name below one"
        );
    }

    #[test]
    fn an_unquoted_path_with_spaces_is_never_split_or_extended() {
        let mut w = world();
        w.files.insert(r"c:\program files\x.exe".into());
        w.files.insert(r"c:\program.exe".into());
        assert_eq!(
            classify(r"C:\Program Files\x.exe -a", Some(Path::new(CWD)), &w),
            Typed::Go
        );
        assert_eq!(
            classify(r"C:\Program Files\x.exe", Some(Path::new(CWD)), &w),
            Typed::File(exe(r"C:\Program Files\x.exe")),
            "whole, it is the file"
        );
        assert_eq!(
            classify(r"C:\Program", Some(Path::new(CWD)), &w),
            Typed::Go,
            "no extension is added to a path"
        );
    }

    #[test]
    fn names_with_shell_characters_or_controls_start_nothing() {
        for t in [
            "notepad&calc",
            "no|tepad",
            "notepad;x",
            "note^pad",
            "%x%pad",
            "no\ntepad",
            "notepad\r\ncalc",
            "",
            "   ",
            "cmd\u{0}",
        ] {
            assert_eq!(run(t), Typed::Go, "{t:?}");
        }
        // `.` and `..` are folders: the navigation gets them by path.
        assert_eq!(run("."), Typed::Place(r"C:\Work\.".into()));
        assert!(matches!(run(".."), Typed::Go | Typed::Place(_)));
        // Metacharacters after the name are its arguments, passed as one string. Not by a shell for a program, but cmd.exe
        // does read those of a .bat or .cmd it runs: `tool a&calc` with a tool.cmd on PATH starts calc too, as typed.
        assert_eq!(
            run("notepad a&calc"),
            Typed::Program {
                exe: exe(r"C:\Windows\System32\notepad.exe"),
                args: "a&calc".into()
            }
        );
        assert_eq!(
            run(&format!("notepad {}", "a".repeat(3000))),
            Typed::Go,
            "an over-long text"
        );
    }

    #[test]
    fn a_path_entry_that_is_not_an_absolute_local_folder_is_skipped() {
        let mut w = world();
        w.files.insert(r"c:\work\sub\tool.exe".into());
        w.files.insert(r"\\srv\share\tool.exe".into());
        w.path = vec!["", ".", "sub", r"\\srv\share", r"C:\Work\sub"];
        assert_eq!(
            classify("tool", Some(Path::new(CWD)), &w),
            Typed::Program {
                exe: exe(r"C:\Work\sub\tool.exe"),
                args: String::new()
            }
        );
        w.path = vec!["", ".", "sub", r"\\srv\share"];
        assert_eq!(classify("tool", Some(Path::new(CWD)), &w), Typed::Go);
        // An App Paths value that is relative is not used.
        w.apps = vec![("tool.exe", r"sub\tool.exe")];
        assert_eq!(classify("tool", Some(Path::new(CWD)), &w), Typed::Go);
    }

    #[test]
    fn this_module_has_one_caller() {
        // `run_typed` is reached from the address box's Enter key and nowhere else (the command line, the session, the
        // bookmarks, a hand-off, a drop and the palette would all be a way to start things the user did not type).
        let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut callers = Vec::new();
        for entry in std::fs::read_dir(src).unwrap().flatten() {
            let path = entry.path();
            if path.extension().is_some_and(|e| e == "rs")
                && path.file_name().is_some_and(|n| n != "address_run.rs")
            {
                let text = std::fs::read_to_string(&path).unwrap();
                callers.extend(
                    text.lines()
                        .filter(|l| {
                            l.contains("address_run::") && !l.trim_start().starts_with("//")
                        })
                        .map(|l| {
                            format!(
                                "{}: {}",
                                path.file_name().unwrap().to_string_lossy(),
                                l.trim()
                            )
                        }),
                );
            }
        }
        assert_eq!(callers.len(), 1, "{callers:?}");
        assert!(
            callers[0].starts_with("main.rs:") && callers[0].contains("address_run::run_typed("),
            "{callers:?}"
        );
        // And nothing in the module but `run_typed` is visible outside it.
        let own = std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("src")
                .join("address_run.rs"),
        )
        .unwrap();
        let public: Vec<&str> = own.lines().filter(|l| l.starts_with("pub")).collect();
        assert_eq!(public.len(), 1, "{public:?}");
    }
}

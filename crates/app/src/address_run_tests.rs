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
            && path.file_name().is_some_and(|n| {
                n != "address_run.rs" && !n.to_string_lossy().ends_with("_tests.rs")
            })
        {
            let text = std::fs::read_to_string(&path).unwrap();
            callers.extend(
                text.lines()
                    .filter(|l| l.contains("address_run::") && !l.trim_start().starts_with("//"))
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

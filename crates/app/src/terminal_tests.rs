use super::*;

#[test]
fn explicit_preferences_never_fall_back_to_another_family() {
    for kind in [
        TerminalKind::Bash,
        TerminalKind::PowerShell,
        TerminalKind::Cmd,
        TerminalKind::WindowsTerminal,
    ] {
        assert_eq!(choices(kind), vec![kind]);
    }
    assert_eq!(
        choices(TerminalKind::Auto),
        vec![TerminalKind::WindowsTerminal, TerminalKind::Cmd]
    );
}

#[test]
fn terminal_params_escape_semicolons_and_refuse_ambiguous_arguments() {
    assert_eq!(wt_params(r"C:\a b").as_deref(), Some(r#"-d "C:\a b""#));
    assert_eq!(
        wt_params(r"C:\a;calc").as_deref(),
        Some(r#"-d "C:\a\;calc""#)
    );
    assert_eq!(
        wt_params(r"C:\;folder\").as_deref(),
        Some(r#"-d "C:\\;folder\\""#),
        "an existing separator and the trailing separator survive both parsers"
    );
    assert_eq!(wt_params(r"C:\").as_deref(), Some(r#"-d "C:\\""#),);
    assert_eq!(wt_params(r#"C:\a" ; calc"#), None);
    assert_eq!(wt_params("C:\\a\nb"), None);
    assert_eq!(wt_params(r"C:\%TEMP%"), None);
}

#[test]
fn interactive_shell_arguments_never_include_the_browsed_path() {
    assert_eq!(console_args(TerminalKind::Cmd, false), ["/D"]);
    assert_eq!(console_args(TerminalKind::PowerShell, false), ["-NoLogo"]);
    assert_eq!(
        console_args(TerminalKind::PowerShell, true),
        ["-NoLogo", "-NoProfile"]
    );
    assert_eq!(console_args(TerminalKind::Bash, false), ["--login", "-i"]);
    assert_eq!(
        console_args(TerminalKind::Bash, true),
        ["--noprofile", "--norc", "-i"]
    );
}

#[test]
fn candidates_do_not_mix_shell_families() {
    let locations = Locations {
        system: Some(PathBuf::from(r"C:\Windows\System32")),
        programs: vec![PathBuf::from(r"C:\Program Files")],
        local: Some(PathBuf::from(r"C:\Users\user\AppData\Local")),
        path: vec![PathBuf::from(r"D:\tools")],
    };
    let list = |kind| candidates(kind, &locations).into_iter().map(|c| c.exe).collect::<Vec<_>>();
    assert_eq!(
        list(TerminalKind::Cmd),
        [PathBuf::from(r"C:\Windows\System32\cmd.exe")]
    );
    assert_eq!(
        list(TerminalKind::PowerShell),
        [
            PathBuf::from(r"C:\Program Files\PowerShell\7\pwsh.exe"),
            PathBuf::from(r"C:\Users\user\AppData\Local\Programs\PowerShell\7\pwsh.exe"),
            PathBuf::from(r"D:\tools\pwsh.exe"),
            PathBuf::from(r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe"),
        ]
    );
    assert_eq!(
        list(TerminalKind::Bash),
        [
            PathBuf::from(r"C:\Program Files\Git\bin\bash.exe"),
            PathBuf::from(r"C:\Users\user\AppData\Local\Programs\Git\bin\bash.exe"),
            PathBuf::from(r"D:\tools\bash.exe"),
        ]
    );
    assert_eq!(
        list(TerminalKind::WindowsTerminal),
        [
            PathBuf::from(r"C:\Users\user\AppData\Local\Microsoft\WindowsApps\wt.exe"),
            PathBuf::from(r"D:\tools\wt.exe"),
        ]
    );
}

#[test]
fn drive_path_and_cmd_cwd_boundaries() {
    for dir in [r"C:\", r"C:\some folder"] {
        assert!(local_drive(Path::new(dir)).is_some());
        assert!(cmd_cwd_supported(Path::new(dir)));
    }
    for dir in [r"C:relative", r"\rooted", ".", r"..\tool", r"\\server\share"] {
        assert!(local_drive(Path::new(dir)).is_none());
        assert!(!cmd_cwd_supported(Path::new(dir)));
    }
    assert!(!cmd_cwd_supported(Path::new(r"\\?\UNC\server\share")));
}

#[test]
fn path_resolution_rejects_the_browsed_directory_and_only_native_bash() {
    let temp = crate::test_temp::TestDir::new_in(&std::env::temp_dir(), "terminal-path").unwrap();
    let root = temp.path();
    let cwd = root.join("browsed");
    let bin = root.join("bin");
    std::fs::create_dir(&cwd).unwrap();
    std::fs::create_dir(&bin).unwrap();
    std::fs::write(cwd.join("pwsh.exe"), b"not an application").unwrap();
    std::fs::write(bin.join("bash.exe"), b"not an application").unwrap();
    let candidate = |exe| Candidate {
        exe,
        origin: Origin::Path,
    };
    let cwd = cwd.canonicalize().unwrap();
    assert!(
        resolve(
            candidate(cwd.join("pwsh.exe")),
            TerminalKind::PowerShell,
            &cwd
        )
        .is_none()
    );
    assert!(resolve(candidate(bin.join("bash.exe")), TerminalKind::Bash, &cwd).is_none());
    std::fs::write(bin.join("msys-2.0.dll"), b"marker").unwrap();
    let path = bin.join("bash.exe");
    let resolved = resolve(candidate(path.clone()), TerminalKind::Bash, &cwd);
    assert!(
        matches!(resolved, Some(Executable::Direct(exe)) if exe == path.canonicalize().unwrap())
    );
}

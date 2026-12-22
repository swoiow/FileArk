use super::*;

fn p(a: &[&str]) -> std::result::Result<Args, CliError> {
    parse(a.iter().map(|s| s.to_string()))
}

#[test]
fn options_and_paths() {
    let a = p(&[
        "--profile",
        "work",
        "-t",
        "--register",
        "--unregister",
        "--recover",
        "-h",
        "C:\\a",
        "D:\\b",
    ])
    .unwrap();
    assert_eq!(a.paths, ["C:\\a", "D:\\b"]);
    assert_eq!(a.profile.as_deref(), Some("work"));
    assert!(a.new_tab && a.register && a.unregister && a.recover && a.help);
    assert!(p(&["--new-tab"]).unwrap().new_tab);
    assert!(p(&["--help"]).unwrap().help);
}

#[test]
fn equals_forms() {
    let a = p(&["--select=C:\\x\\y.txt", "--profile=p", "--search=a b"]).unwrap();
    assert_eq!(a.select.as_deref(), Some("C:\\x\\y.txt"));
    assert_eq!(a.profile.as_deref(), Some("p"));
    assert_eq!(a.search.as_deref(), Some("a b"));
    assert_eq!(p(&["--search", "q"]).unwrap().search.as_deref(), Some("q"));
    assert_eq!(
        p(&["--select", "C:\\f"]).unwrap().select.as_deref(),
        Some("C:\\f")
    );
}

#[test]
fn explorer_style() {
    assert_eq!(
        p(&["/select,C:\\f.txt"]).unwrap().select.as_deref(),
        Some("C:\\f.txt")
    );
    assert_eq!(
        p(&["/select,", "C:\\f.txt"]).unwrap().select.as_deref(),
        Some("C:\\f.txt")
    );
    assert_eq!(
        p(&["/SELECT,C:\\a b\\f.txt"]).unwrap().select.as_deref(),
        Some("C:\\a b\\f.txt")
    );
    let a = p(&["/e", "/n", "/root,C:\\r"]).unwrap();
    assert_eq!(a.paths, ["C:\\r"]);
    assert_eq!(a.select, None);
    assert_eq!(p(&["/e,C:\\x"]).unwrap().paths, ["C:\\x"]);
    assert_eq!(p(&["/n,/e,C:\\a,b"]).unwrap().paths, ["C:\\a,b"]);
    assert_eq!(
        p(&["/n,/e,/select,C:\\f.txt"]).unwrap().select.as_deref(),
        Some("C:\\f.txt")
    );
    assert_eq!(p(&["/separate,C:\\x"]).unwrap().paths, ["C:\\x"]);
    assert_eq!(p(&["/e,"]).unwrap(), Args::default());
    assert!(!p(&["/n"]).unwrap().forward);
}

#[test]
fn explorer_names_and_artefacts() {
    // "C:\" through the C runtime's quoting arrives as C:" ; a trailing backslash goes except on a root.
    assert_eq!(p(&["C:\""]).unwrap().paths, ["C:\\"]);
    assert_eq!(p(&["C:\\"]).unwrap().paths, ["C:\\"]);
    assert_eq!(p(&["C:"]).unwrap().paths, ["C:\\"]);
    assert_eq!(p(&["C:\\Users\\"]).unwrap().paths, ["C:\\Users"]);
    assert_eq!(p(&["C:\\Users\\x\""]).unwrap().paths, ["C:\\Users\\x"]);
    assert_eq!(p(&["C:\\Users\\x\" "]).unwrap().paths, ["C:\\Users\\x"]);
    assert_eq!(p(&["/e,C:\""]).unwrap().paths, ["C:\\"]);
    for n in [
        "shell:Downloads",
        "shell:::{20D04FE0-3AEA-1069-A2D8-08002B30309D}",
        "::{20D04FE0-3AEA-1069-A2D8-08002B30309D}",
        "\\\\server\\share",
        "ftp://h/x",
    ] {
        assert_eq!(p(&[n]).unwrap().paths, [n], "{n}");
    }
    assert_eq!(
        p(&["\\\\server\\share\\"]).unwrap().paths,
        ["\\\\server\\share"]
    );
    assert_eq!(p(&[]).unwrap(), Args::default());
}

#[test]
fn a_file_opens_its_folder_selected() {
    let dir = std::env::temp_dir().join(format!("rexplorer-cli-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let f = dir.join("a.txt");
    std::fs::write(&f, "x").unwrap();
    let fs = f.display().to_string();
    let a = p(&[fs.as_str()]).unwrap();
    assert_eq!((a.paths.len(), a.select.as_deref()), (0, Some(fs.as_str())));
    let ds = dir.display().to_string();
    assert_eq!(p(&[ds.as_str()]).unwrap().paths, std::slice::from_ref(&ds));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_file_over_260_characters_opens_its_folder_selected() {
    let root = std::env::temp_dir().join(format!("rexplorer-cli-long-{}", std::process::id()));
    let dir = (0..6).fold(root.clone(), |d, i| {
        d.join(format!("{i}-{}", "x".repeat(50)))
    });
    std::fs::create_dir_all(&dir).unwrap();
    let f = dir.join("a.txt");
    std::fs::write(&f, "x").unwrap();
    let fs = f.display().to_string();
    assert!(fs.len() > 260, "{}", fs.len());
    let a = p(&[fs.as_str()]).unwrap();
    let _ = std::fs::remove_dir_all(&root);
    assert_eq!((a.paths.len(), a.select.as_deref()), (0, Some(fs.as_str())));
}

#[test]
fn forwarded_to_explorer() {
    // `forward` asks the caller to judge the raw line (`forward_of`); a link counts only when it is alone.
    for a in [
        &["/idlist,:123:456"][..],
        &["/root,/idlist,:1:2"],
        &["ms-settings:display"],
        &["ms-settings:"],
        &["https://example.com"],
        &["shell:AppsFolder\\Microsoft.WindowsCalculator_8wekyb3d8bbwe!App"],
        &["C:\\x", "/idlist,1"],
    ] {
        assert_eq!(
            p(a).unwrap(),
            Args {
                forward: true,
                ..Default::default()
            },
            "{a:?}"
        );
    }
    // Beside anything else a link is a path, which the navigation refuses.
    for a in [
        &["rexprobe-e:g1", "shell:AppsFolder\\rexplorer.bogus!x"][..],
        &["https://example.com", "C:\\x"],
        &["--new-tab", "ms-settings:"],
        &["https://a b"],
        &["shell:AppsFolder\\..\\x"],
        &["http:"],
    ] {
        let got = p(a).unwrap();
        assert!(!got.forward && !got.paths.is_empty(), "{a:?} {got:?}");
    }
}

#[test]
fn an_unknown_switch_is_skipped_and_an_idlist_with_a_path_is_that_path() {
    for a in [&["/zzz"][..], &["/select,"], &["/select"], &["/root,"], &["/zzz,/n"]] {
        assert_eq!(p(a).unwrap(), Args::default(), "{a:?}");
    }
    for a in [
        &["/zzz", "/e,C:\\x"][..],
        &["/zzz,C:\\x"],
        &["/idlist,:1:2,C:\\x"],
        &["/separate,/idlist,:1:2,C:\\x\\"],
        &["/root,/e,C:\\x"],
    ] {
        assert_eq!(
            p(a).unwrap(),
            Args {
                paths: vec!["C:\\x".into()],
                ..Default::default()
            },
            "{a:?}"
        );
    }
    // A link after a switch is a path too, which the navigation refuses.
    for a in ["/root,shell:AppsFolder\\a!b", "/e,https://h", "/idlist,:1:2,ms-settings:x"] {
        let got = p(&[a]).unwrap();
        assert!(!got.forward && got.paths.len() == 1, "{a} {got:?}");
    }
}

#[test]
fn only_a_lone_link_or_a_plain_idlist_line_reaches_another_program() {
    let link = |s: &str| Some(Forward::Link(s.to_string()));
    let line = |s: &str| Some(Forward::Explorer(s.to_string()));
    // What Start, the taskbar, installers and the shell pass to `explorer.exe`.
    assert_eq!(
        forward_of("ms-settings:display"),
        link("ms-settings:display")
    );
    assert_eq!(forward_of("ms-settings:"), link("ms-settings:"));
    assert_eq!(
        forward_of("\"https://example.com/a?b=1\" "),
        link("https://example.com/a?b=1")
    );
    assert_eq!(
        forward_of("mailto:me@example.com"),
        link("mailto:me@example.com")
    );
    // Opened by itself, Explorer never splits it: the link's program gets the whole text as one link.
    assert_eq!(
        forward_of("https://a,rexprobe-e:b"),
        link("https://a,rexprobe-e:b")
    );
    assert_eq!(
        forward_of("shell:AppsFolder\\Microsoft.WindowsCalculator_8wekyb3d8bbwe!App"),
        link("shell:AppsFolder\\Microsoft.WindowsCalculator_8wekyb3d8bbwe!App")
    );
    assert_eq!(forward_of("/idlist,:123:456"), line("/idlist,:123:456"));
    assert_eq!(
        forward_of("/separate,/idlist,:123:456,"),
        line("/separate,/idlist,:123:456")
    );
    assert_eq!(
        forward_of("/n /e,/root,/IDLIST,:1:2"),
        line("/n,/e,/root,/IDLIST,:1:2")
    );
    assert_eq!(
        forward_of("\"/select,/idlist,:1:2\""),
        line("/select,/idlist,:1:2")
    );
    // Item 59's lines, the comma, `=` and quote forms, and anything else beside a link or `/idlist`: nothing.
    for bad in [
        "rexprobe-e:g1 shell:AppsFolder\\rexplorer.bogus!x",
        "rexprobe-e:g2 /idlist,:0:0",
        "rexprobe-e:g4 /e,/root,shell:AppsFolder\\rexplorer.bogus!x",
        "https-like-probe://a,rexprobe-e:b",
        "shell:AppsFolder\\rexplorer.bogus!x,rexprobe-e:b",
        "/idlist,:0:0,rexprobe-e:b",
        "/idlist=rexprobe-e:b",
        "\"/idlist,:0:0\"rexprobe-e:b",
        "/idlist,:0:0 C:\\Windows",
        "/zzz",
        "/zzz,rexprobe-e:b",
        "/select,",
        "/idlist,1",
        "/idlist,:1:2x",
        "/idlist,:1:2\nrexprobe-e:b",
        "\"https://a\" \"b\"",
        "\"https://a b\"",
        "https://a\tb",
        "\"https://a",
        "rexprobe-e:x",
        "shell:AppsFolder\\",
        "shell:AppsFolder\\..\\..\\x",
        "shell:AppsFolder\\{6D809377-6AF0-444B-8957-A3773F02200E}\\a b\\x.exe",
        "http:",
        "",
    ] {
        assert_eq!(forward_of(bad), None, "{bad:?}");
    }
}

#[test]
fn other_schemes_are_not_handed_to_explorer() {
    // They stay paths, which the navigation refuses (folder::is_place_name): Explorer would start their program.
    for s in [
        "ms-msdt:/id x",
        "search-ms:query=x",
        "javascript:x",
        "vbscript:x",
        "rexprobe-none:x",
        "x.cmd::$DATA",
    ] {
        let a = p(&[s]).unwrap();
        assert!(!a.forward && a.paths == [s], "{s}");
        let sel = format!("/select,{s}");
        let a = p(&[sel.as_str()]).unwrap();
        assert!(!a.forward && a.select.as_deref() == Some(s), "/select,{s}");
        assert!(!crate::folder::is_place_name(s), "{s}");
    }
}

#[test]
fn command_line_tail() {
    assert_eq!(
        tail(r#""C:\a b\rexplorer.exe" /idlist,:1:2 x"#),
        "/idlist,:1:2 x"
    );
    assert_eq!(
        tail(r#"rexplorer.exe   "/select,C:\x""#),
        r#""/select,C:\x""#
    );
    assert_eq!(tail("rexplorer.exe"), "");
    assert_eq!(tail(r#""C:\rexplorer.exe""#), "");
}

#[test]
fn options_after_a_path_are_paths() {
    let a = p(&["C:\\x", "--uninstall", "--profile"]).unwrap();
    assert!(!a.uninstall && a.profile.is_none());
    assert_eq!(a.paths, ["C:\\x", "--uninstall", "--profile"]);
    // The same after an Explorer switch, which sets no path of its own: an unquoted `/select,` path with spaces.
    for first in ["/select,C:\\dl\\a", "/n", "/e,/select,C:\\dl\\a"] {
        let a = p(&[first, "--uninstall", "--quiet", "--import-explorer"]).unwrap();
        assert!(
            !a.uninstall && !a.quiet && !a.import_explorer && !a.forward,
            "{first}"
        );
        assert_eq!(
            a.paths,
            ["--uninstall", "--quiet", "--import-explorer"],
            "{first}"
        );
    }
    // Options before the switch are the caller's own.
    assert!(p(&["--new-tab", "/select,C:\\dl\\a"]).unwrap().new_tab);
}

#[test]
fn errors() {
    assert_eq!(
        p(&["--bogus"]).unwrap_err().to_string(),
        "unknown option: --bogus"
    );
    assert!(p(&["--select"]).is_err());
    assert!(p(&["--profile"]).is_err());
    let a = p(&["--install", "--uninstall"]).unwrap();
    assert!(a.install && a.uninstall && !a.forward);
}

#[test]
fn import_explorer_flags() {
    let a = p(&["--import-explorer", "--overwrite"]).unwrap();
    assert!(a.import_explorer && a.overwrite && !a.forward);
    let a = p(&["--import-explorer"]).unwrap();
    assert!(a.import_explorer && !a.overwrite);
    assert!(p(&["--elevated"]).unwrap().elevated && !p(&[]).unwrap().elevated);
    assert!(p(&["--desktop"]).unwrap().desktop && !p(&[]).unwrap().desktop);
}

#[test]
fn payload_round_trip() {
    let a = Args {
        paths: vec!["C:\\a".into(), "D:\\b c".into()],
        select: Some("C:\\a\\f.txt".into()),
        search: Some("x=y".into()),
        new_tab: true,
        ..Default::default()
    };
    assert!(payload(&a).starts_with("v=1\n"));
    assert_eq!(parse_payload(&payload(&a)), Some(a));
    assert_eq!(parse_payload("junk\nfoo=bar\n"), Some(Args::default()));
}

#[test]
fn payload_leaves_out_a_value_with_a_line_break() {
    let a = Args {
        paths: vec!["C:\\a\nselect=C:\\secret".into(), "C:\\b".into()],
        search: Some("x\rnewtab=1".into()),
        ..Default::default()
    };
    assert_eq!(
        parse_payload(&payload(&a)),
        Some(Args {
            paths: vec!["C:\\b".into()],
            ..Default::default()
        })
    );
}

#[test]
fn payload_without_version_is_accepted_and_other_versions_rejected() {
    let old = parse_payload("path=C:\\x\nnewtab=1\n").unwrap();
    assert!(old.new_tab && old.paths == ["C:\\x"]);
    assert_eq!(parse_payload("v=0\npath=C:\\x\n"), None);
    assert_eq!(parse_payload(&format!("v={}\n", PROTOCOL + 1)), None);
    assert_eq!(parse_payload("v=\n"), None);
}

/// Every documented flag and Explorer-style form sets exactly its own field and nothing else.
#[test]
fn each_flag_sets_exactly_its_field() {
    let d = Args::default;
    let cases: Vec<(Vec<&str>, Args)> = vec![
        (
            vec!["--select", "C:\\x"],
            Args {
                select: Some("C:\\x".into()),
                ..d()
            },
        ),
        (
            vec!["--select=C:\\x"],
            Args {
                select: Some("C:\\x".into()),
                ..d()
            },
        ),
        (
            vec!["/select,C:\\x"],
            Args {
                select: Some("C:\\x".into()),
                ..d()
            },
        ),
        (
            vec!["/select,", "C:\\x"],
            Args {
                select: Some("C:\\x".into()),
                ..d()
            },
        ),
        (
            vec!["--profile", "w"],
            Args {
                profile: Some("w".into()),
                ..d()
            },
        ),
        (
            vec!["--profile=w"],
            Args {
                profile: Some("w".into()),
                ..d()
            },
        ),
        (
            vec!["--new-tab"],
            Args {
                new_tab: true,
                ..d()
            },
        ),
        (
            vec!["-t"],
            Args {
                new_tab: true,
                ..d()
            },
        ),
        (
            vec!["--search", "q"],
            Args {
                search: Some("q".into()),
                ..d()
            },
        ),
        (
            vec!["--search=q"],
            Args {
                search: Some("q".into()),
                ..d()
            },
        ),
        (
            vec!["--register"],
            Args {
                register: true,
                ..d()
            },
        ),
        (
            vec!["--unregister"],
            Args {
                unregister: true,
                ..d()
            },
        ),
        (
            vec!["--install"],
            Args {
                install: true,
                ..d()
            },
        ),
        (
            vec!["--uninstall"],
            Args {
                uninstall: true,
                ..d()
            },
        ),
        (vec!["--quiet"], Args { quiet: true, ..d() }),
        (
            vec!["--install", "--quiet"],
            Args {
                install: true,
                quiet: true,
                ..d()
            },
        ),
        (
            vec!["--import-explorer"],
            Args {
                import_explorer: true,
                ..d()
            },
        ),
        (
            vec!["--overwrite"],
            Args {
                overwrite: true,
                ..d()
            },
        ),
        (
            vec!["--check-updates"],
            Args {
                check_updates: Some(true),
                ..d()
            },
        ),
        (
            vec!["--no-check-updates"],
            Args {
                check_updates: Some(false),
                ..d()
            },
        ),
        (
            vec!["--recover"],
            Args {
                recover: true,
                ..d()
            },
        ),
        (
            vec!["--elevated"],
            Args {
                elevated: true,
                ..d()
            },
        ),
        (
            vec!["--desktop"],
            Args {
                desktop: true,
                ..d()
            },
        ),
        (
            vec!["--desktop-icons"],
            Args {
                desktop_icons: true,
                ..d()
            },
        ),
        (
            vec!["--new-window"],
            Args {
                new_window: true,
                ..d()
            },
        ),
        (vec!["-h"], Args { help: true, ..d() }),
        (vec!["--help"], Args { help: true, ..d() }),
        (
            vec!["/e,C:\\x"],
            Args {
                paths: vec!["C:\\x".into()],
                ..d()
            },
        ),
        (
            vec!["/root,C:\\x"],
            Args {
                paths: vec!["C:\\x".into()],
                ..d()
            },
        ),
        (vec!["/n"], d()),
        (vec!["/separate"], d()),
        (
            vec!["C:\\x\\"],
            Args {
                paths: vec!["C:\\x".into()],
                ..d()
            },
        ),
        (
            vec!["/idlist,1"],
            Args {
                forward: true,
                ..d()
            },
        ),
        (
            vec!["ms-settings:"],
            Args {
                forward: true,
                ..d()
            },
        ),
    ];
    for (argv, want) in cases {
        assert_eq!(p(&argv).unwrap(), want, "{argv:?}");
    }
}

#[test]
fn desktop_icons_flag() {
    let a = p(&["--desktop-icons"]).unwrap();
    assert!(a.desktop_icons && !a.desktop);
    let a = p(&["--desktop"]).unwrap();
    assert!(a.desktop && !a.desktop_icons);
    let a = p(&[]).unwrap();
    assert!(!a.desktop && !a.desktop_icons);
}

#[test]
fn only_a_launch_without_a_place_names_none() {
    assert!(parse(Vec::<String>::new()).unwrap().names_no_place());
    for some in [
        vec![r"C:\x"],
        vec![r"/select,C:\x"],
        vec!["--search", "a"],
        vec!["--recover"],
        vec!["--restart"],
    ] {
        assert!(
            !parse(some.iter().map(|s| s.to_string())).unwrap().names_no_place(),
            "{some:?}"
        );
    }
}

#[test]
fn new_window_flag() {
    let a = p(&["--new-window", "C:\\x"]).unwrap();
    assert!(a.new_window && a.paths == ["C:\\x"]);
    assert!(
        !parse_payload(&payload(&Args {
            new_window: true,
            ..Default::default()
        }))
        .unwrap()
        .new_window
    );
}

#[test]
fn only_the_setup_file_name_opens_setup() {
    let is = |n: &str| is_setup_exe(&std::path::Path::new(r"C:\rexplorer-setup").join(n));
    assert!(is("rexplorer-setup-1.4.0-x64.exe") && is("Rexplorer-Setup-1.4.0-arm64 (1).exe"));
    assert!(
        !is("rexplorer.exe") && !is("rexplorer-1.4.0-x64.exe"),
        "neither the program nor Update now's exe, whatever the folder"
    );
    assert!(p(&["--setup"]).unwrap().setup && !p(&[]).unwrap().setup);
}

#[test]
fn usage_mentions_every_option() {
    let u = usage();
    assert!(u.starts_with("rexplorer [options] [folder...]\n"));
    for o in [
        "--select",
        "/select,",
        "--profile",
        "--new-tab",
        "-t",
        "--register",
        "--unregister",
        "--setup",
        "--install",
        "--uninstall",
        "--quiet",
        "--import-explorer",
        "--overwrite",
        "--check-updates",
        "--no-check-updates",
        "--recover",
        "--elevated",
        "--desktop",
        "--desktop-icons",
        "--new-window",
        "--search",
        "-h",
        "--help",
    ] {
        assert!(u.contains(o), "{o}");
    }
}

fn flags(u: &str) -> std::collections::BTreeSet<String> {
    // A comma after a flag belongs to the sentence, and not every language writes it as `,` (Arabic uses `،`).
    u.split(|c: char| !(c.is_ascii_alphanumeric() || c == '-' || c == '/' || c == ','))
        .filter(|w| w.starts_with("--") || w.starts_with('/'))
        .map(|w| w.trim_end_matches(',').to_string())
        .collect()
}

#[test]
fn translated_usage_keeps_every_option() {
    for text in [crate::i18n::ES, crate::i18n::AR] {
        let (en, sp) = (usage(), usage_in(&crate::i18n::Table::new(Some(text))));
        assert_ne!(en, sp, "the translated table is used");
        assert_eq!(flags(&en), flags(&sp));
        assert!(flags(&sp).len() >= 15);
        let first = if text == crate::i18n::AR {
            "\u{200E}rexplorer [options] [folder...]\u{200E}\n"
        } else {
            "rexplorer [options] [folder...]\n"
        };
        assert!(sp.starts_with(first), "{sp}");
        if text == crate::i18n::AR {
            assert!(
                sp.lines().skip(1).all(|l| l.starts_with("  \u{200E}-")),
                "every option column is marked left to right: {sp}"
            );
        }
        for o in [
            "-t",
            "-h",
            "<path>",
            "<text>",
            "/select,<path>",
            r"%LOCALAPPDATA%\Programs",
            "settings.ini",
        ] {
            assert!(sp.contains(o), "{o}");
        }
    }
}

#[test]
fn every_opt_key_has_a_usage_line_and_back() {
    let keys: Vec<String> = crate::i18n::Table::parse(crate::i18n::EN)
        .into_keys()
        .filter(|k| k.starts_with("cli.opt."))
        .collect();
    assert_eq!(keys.len(), OPTS.len());
    assert!(
        OPTS.iter().all(|(_, k)| keys.iter().any(|x| x == k)),
        "{keys:?}"
    );
    let u = usage();
    for (name, _) in OPTS {
        assert!(
            u.lines().any(|l| l.trim_start().starts_with(name)),
            "{name}"
        );
    }
    assert_eq!(u.lines().count(), OPTS.len() + 1);
}

#[test]
fn usage_columns_align_in_every_language() {
    for (code, text) in crate::i18n::BUILTIN {
        let table = crate::i18n::Table::new((code != "en").then_some(text));
        for l in usage_in(&table).lines().skip(1) {
            let l = &l.replacen('\u{200E}', "", 2);
            assert!(l.starts_with("  -"), "{l}");
            assert_eq!(l.chars().nth(21), Some(' '), "{l}");
            assert_ne!(l.chars().nth(22), Some(' '), "{l}");
        }
    }
}

/// The help says which flag only installs the program and which one takes Explorer's place.
#[test]
fn help_separates_install_from_taking_over() {
    let u = usage();
    let line = |opt: &str| u.lines().find(|l| l.trim_start().starts_with(opt)).unwrap().to_string();
    assert!(
        line("--install").contains("Explorer still opens folders"),
        "{u}"
    );
    assert!(line("--register").contains("default file manager"), "{u}");
    assert!(
        line("--unregister").contains("back to Windows Explorer")
            && line("--unregister").contains("--register"),
        "{u}"
    );
    assert!(line("--uninstall ").contains("back to Explorer"), "{u}");
    let quiet = line("--quiet");
    assert!(
        ["--install", "--uninstall", "--register", "--unregister", "--import-explorer"]
            .iter()
            .all(|f| quiet.contains(f)),
        "{quiet}"
    );
    let a = p(&["--register", "--quiet"]).unwrap();
    assert!(a.register && a.quiet && !a.install);
    for opt in ["--check-updates ", "--no-check-updates"] {
        assert!(line(opt).contains("--install"), "{u}");
    }
    let a = p(&["--install", "--quiet", "--no-check-updates"]).unwrap();
    assert!(a.install && a.quiet && a.check_updates == Some(false));
}

#[test]
fn argument_errors_carry_the_option() {
    assert_eq!(
        p(&["--select"]).unwrap_err().to_string(),
        "--select needs a value"
    );
    assert_eq!(
        p(&["--nope=1"]).unwrap_err().to_string(),
        "unknown option: --nope=1"
    );
}

#[test]
fn fuzz_command_line_and_payload() {
    for seed in 0..500 {
        let mut r = crate::fuzz::Rng::new(seed);
        let line = r.text(crate::fuzz::TOKENS, 20);
        let args: Vec<String> = (0..r.below(6)).map(|_| r.text(crate::fuzz::TOKENS, 6)).collect();
        let values: Vec<String> = (0..4).map(|_| r.text(crate::fuzz::TOKENS, 6)).collect();
        fuzz_check(&line, &args, &values, seed % 2 == 0);
    }
}

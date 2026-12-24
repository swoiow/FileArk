use super::*;

fn tmp(tag: &str) -> PathBuf {
    let d = std::env::temp_dir()
        .join(format!("filebox-settings-{}", std::process::id()))
        .join(tag);
    let _ = std::fs::remove_dir_all(&d);
    // Another test's cleanup can remove the shared parent between the two steps of create_dir_all: try again.
    assert!(
        (0..5).any(|_| std::fs::create_dir_all(&d).is_ok()),
        "{}",
        d.display()
    );
    d
}

fn cleanup(tag: &str) {
    let base = std::env::temp_dir().join(format!("filebox-settings-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(base.join(tag));
    // Only succeeds once the last test's folder is gone, so the per-process folder does not pile up in %TEMP%.
    let _ = std::fs::remove_dir(base);
}

#[test]
fn bounded_read_distinguishes_missing_encoding_and_size() {
    let d = tmp("bounded-read");
    let p = d.join("data.txt");
    assert_eq!(
        read_bytes_limited(&p, 4).unwrap_err().kind(),
        std::io::ErrorKind::NotFound
    );
    std::fs::write(&p, [b'a', 0xff, b'b', b'c']).unwrap();
    assert_eq!(read_bytes_limited(&p, 4).unwrap(), [b'a', 0xff, b'b', b'c']);
    assert_eq!(
        read_limited(&p, 4).unwrap_err().kind(),
        std::io::ErrorKind::InvalidData
    );
    assert_eq!(
        read_bytes_limited(&p, 3).unwrap_err().kind(),
        std::io::ErrorKind::FileTooLarge
    );
    assert_eq!(
        read_limited(&p, 3).unwrap_err().kind(),
        std::io::ErrorKind::FileTooLarge
    );
    std::fs::write(&p, "").unwrap();
    assert!(read_limited(&p, 0).unwrap().is_empty());
    cleanup("bounded-read");
}

#[test]
fn a_damaged_settings_file_is_kept_and_copied_once() {
    assert!(is_damaged(&[0xff, 0xfe, 0x00, 0x41, 0x80]), "no UTF-8 text");
    assert!(
        is_damaged(b"hello world\nfoo=bar\n[other]\nx=1\n"),
        "no known section"
    );
    assert!(
        !is_damaged(b"") && !is_damaged(b"  \r\n") && !is_damaged("\u{feff}".as_bytes()),
        "empty"
    );
    assert!(
        !is_damaged(b"[general]\nlanguage=en\n")
            && !is_damaged(b"[profile x]\nshow_hidden=true\n")
            && !is_damaged(b"; c\n[keys]\ncmd.x=Ctrl+T\n")
    );
    assert!(
        !is_damaged(b"; only comments\r\n# here\r\n\r\n"),
        "comments only"
    );
    let d = tmp("damaged");
    let _fixture_guard = writer::fixture_transaction(&d);
    let bytes = [0xffu8, 0x00, 0x13, 0x37];
    std::fs::write(d.join("settings.ini"), bytes).unwrap();
    assert!(Settings::keep_damaged(&d), "copied and told");
    assert!(!Settings::keep_damaged(&d), "told once");
    assert_eq!(
        std::fs::read(d.join("settings.ini")).unwrap(),
        bytes,
        "left as it is"
    );
    assert_eq!(std::fs::read(d.join("settings.ini.bad")).unwrap(), bytes);
    assert_eq!(
        Settings::load_from(&d).profiles,
        Settings::default().profiles,
        "the defaults"
    );
    Settings::ensure_files(&d);
    assert_eq!(
        std::fs::read(d.join("settings.ini")).unwrap(),
        bytes,
        "not stamped over"
    );
    // Text with no known section: left byte for byte by the start; the user's own change is saved, the copy kept.
    let text = b"hello world\nfoo=bar\n";
    std::fs::write(d.join("settings.ini"), text).unwrap();
    Settings::ensure_files(&d);
    assert_eq!(
        std::fs::read(d.join("settings.ini")).unwrap(),
        text,
        "not stamped over"
    );
    assert!(read_settings(&d.join("settings.ini")).is_err());
    Settings {
        language: "es".into(),
        ..Settings::default()
    }
    .save_to(&d)
    .unwrap();
    assert_eq!(
        Settings::load_from(&d).language,
        "es",
        "a change is not lost"
    );
    assert_eq!(
        std::fs::read(d.join("settings.ini.bad")).unwrap(),
        text,
        "the damaged file's copy"
    );
    std::fs::write(d.join("settings.ini"), "[general]\nlanguage=es\n").unwrap();
    assert!(!Settings::keep_damaged(&d), "a good file");
    cleanup("damaged");
}

#[test]
fn utf16_and_ansi_settings_files_are_read() {
    let d = tmp("encodings");
    let _fixture_guard = writer::fixture_transaction(&d);
    let utf16: Vec<u8> = [0xff, 0xfe]
        .into_iter()
        .chain("[general]\r\nlanguage=es\r\n".encode_utf16().flat_map(u16::to_le_bytes))
        .collect();
    std::fs::write(d.join("settings.ini"), &utf16).unwrap();
    assert!(!is_damaged(&utf16));
    assert_eq!(Settings::load_from(&d).language, "es");
    // One byte above 0x7f in a value: no UTF-8, read in the ANSI code page; the other settings stay.
    let ansi = b"[general]\r\nlanguage=es\r\n[profile default]\r\nbookmark.Caf\xe9=C:\\x\r\n";
    std::fs::write(d.join("settings.ini"), ansi).unwrap();
    assert!(!is_damaged(ansi) && !Settings::keep_damaged(&d));
    assert_eq!(Settings::load_from(&d).language, "es");
    Settings::ensure_files(&d);
    assert!(
        std::str::from_utf8(&std::fs::read(d.join("settings.ini")).unwrap())
            .is_ok_and(|t| t.contains("language=es")),
        "saved as UTF-8"
    );
    cleanup("encodings");
}

#[test]
fn contrast_never_read_or_written() {
    assert_eq!(Theme::light().contrast, None);
    assert_eq!(
        Theme::from_ini(
            "x",
            "[theme]
dark=false"
        )
        .contrast,
        None
    );
    let c = Contrast {
        highlight_text: 1,
        hot: 2,
        gray: 3,
        button_face: 4,
        button_text: 5,
    };
    let ini = Theme {
        contrast: Some(c),
        ..Theme::light()
    }
    .to_ini();
    assert!(!ini.contains("hot") && !ini.contains("contrast"), "{ini}");
    assert_eq!(Theme::from_ini("x", &ini).contrast, None);
}

#[test]
fn system_theme_follows_the_app_mode() {
    assert_eq!(resolve_theme_name("system", true), "dark");
    assert_eq!(resolve_theme_name("System", false), "light");
    assert_eq!(resolve_theme_name("sepia", true), "sepia");
    assert_eq!(
        Settings::default().theme(resolve_theme_name("system", false)).name,
        "light"
    );
}

#[test]
fn ini_round_trip() {
    let text =
        "top = 1\n; comment\n# other\n[a b]\n  k =  v with  spaces \n\nx=y\n[empty]\n[a b]\nz=\n";
    let p = parse_ini(text);
    assert_eq!(
        p[0],
        ("".to_string(), vec![("top".to_string(), "1".to_string())])
    );
    assert_eq!(p[1].1[0], ("k".to_string(), "v with  spaces".to_string()));
    assert_eq!(p.len(), 4);
    assert_eq!(parse_ini(&write_ini(&p)), p);
}

#[test]
fn colors() {
    assert_eq!(parse_color("#FF8000"), Some(0x0000_80FF));
    assert_eq!(parse_color("#102030"), Some(0x0030_2010));
    assert_eq!(format_color(0x0030_2010), "#102030");
    assert_eq!(parse_color("102030"), None);
    assert_eq!(parse_color("#12345"), None);
    assert_eq!(parse_color("#GG0000"), None);
}

#[test]
fn empty_dir_is_defaults() {
    let d = tmp("empty");
    assert_eq!(Settings::load_from(&d), Settings::default());
    assert_eq!(Settings::load_from(&d.join("missing")), Settings::default());
    cleanup("empty");
}

#[test]
fn save_then_load() {
    let d = tmp("save");
    let _fixture_guard = writer::fixture_transaction(&d);
    let mut s = Settings::default();
    let mut custom = Theme::light();
    custom.name = "sepia".into();
    custom.accent = 0x0012_3456;
    custom.icon_theme = Some("fluent".into());
    custom.font_size = 11;
    s.themes.push(custom);
    s.profiles.push(Profile {
        name: "work".into(),
        theme: "sepia".into(),
        show_preview: true,
        show_hidden: true,
        show_extensions: false,
        single_click: true,
        restore_tabs: true,
        win_e_window: true,
        collapse_windows_menu: true,
        context_menu_view: true,
        context_menu_sort: false,
        terminal: TerminalKind::Bash,
        diag_log: true,
        search_delay_ms: 400,
        hover_preview_ms: 1500,
        underline_titles: "always".into(),
        show_recent: false,
        show_frequent: false,
        show_cloud_files: false,
        show_status: false,
        show_folder_title: true,
        preview_handlers: false,
        item_checkboxes: true,
        show_protected: true,
        compact_view: true,
        density: "gallery".to_string(),
        corner_radius: 6,
        never_thumbnails: true,
        hide_gallery_names: true,
        full_path_title: true,
        item_tips: false,
        search_system: false,
        search_archives: true,
        search_contents: true,
        check_updates: true,
        verify_copies: true,
        expand_to_folder: Some(true),
        bookmarks: vec![("Repos".into(), r"C:\Users\x\My Repos".into())],
        ..Profile::default_profile()
    });
    s.active = "work".into();
    s.keys = vec![("cmd.new_tab".into(), "Ctrl+Y".into())];
    s.language = "es".into();
    s.save_to(&d).unwrap();
    let back = Settings::load_from(&d);
    assert_eq!(back, s);
    assert_eq!(back.active_profile().name, "work");
    assert_eq!(back.theme("nope").name, "dark");
    cleanup("save");
}

#[test]
fn missing_new_keys_take_defaults() {
    let p = Profile::from_section(
        "x",
        &[("show_hidden".into(), "true".into()), ("search_delay_ms".into(), "junk".into())],
    );
    assert!(p.show_hidden && p.show_extensions && !p.single_click);
    assert!(!p.show_folder_title);
    assert_eq!((p.search_delay_ms, p.hover_preview_ms), (250, 2000));
    assert_eq!(p.underline_titles, "hover");
    assert!(
        p.show_recent
            && p.show_frequent
            && p.show_cloud_files
            && p.show_status
            && p.preview_handlers
            && p.search_system
    );
    assert!(
        !p.item_checkboxes
            && !p.search_archives
            && !p.search_contents
            && !p.restore_tabs
            && !p.win_e_window
    );
    assert!(
        !p.show_protected
            && !p.compact_view
            && !p.never_thumbnails
            && !p.hide_gallery_names
            && !p.full_path_title
            && p.item_tips
    );
    assert!(!p.check_updates, "the update check is opt-in");
    assert!(!Profile::from_section("x", &[("check_updates".into(), "junk".into())]).check_updates);
    // Absent (or unreadable): the tree follows Explorer's "Expand to open folder"; set: the profile decides.
    assert_eq!(p.expand_to_folder, None);
    assert_eq!(
        Profile::from_section("x", &[("expand_to_folder".into(), "false".into())]).expand_to_folder,
        Some(false)
    );
    assert!(
        !Profile::default_profile()
            .to_section()
            .1
            .iter()
            .any(|(k, _)| k == "expand_to_folder"),
        "not written unless set"
    );
    assert_eq!(
        Profile::from_section("x", &[("underline_titles".into(), "junk".into())]).underline_titles,
        "hover"
    );
    // Corner radius: absent, empty or anything but 0/3/6 is the default 3, which is not written.
    assert_eq!(p.corner_radius, CORNER_RADIUS_DEFAULT);
    for (value, want) in [("0", 0), ("3", 3), ("6", 6), ("5", 3), ("-1", 3), ("junk", 3), ("", 3)] {
        assert_eq!(
            Profile::from_section("x", &[("corner_radius".into(), value.into())]).corner_radius,
            want,
            "corner_radius={value}"
        );
    }
    assert!(
        !Profile::default_profile()
            .to_section()
            .1
            .iter()
            .any(|(k, _)| k == "corner_radius"),
        "the default radius is sparse: not written"
    );
    let mut square = Profile::default_profile();
    square.corner_radius = 0;
    assert!(
        square.to_section().1.iter().any(|(k, v)| k == "corner_radius" && v == "0"),
        "a non-default radius is written"
    );
    assert!(
        !Profile::from_section("x", &[("tab_reuse".into(), "off".into())])
            .to_section()
            .1
            .iter()
            .any(|(k, _)| k == "tab_reuse"),
        "retired preference must not control directory ownership"
    );
    assert!(!p.diag_log, "diagnostic streaming is opt-in");
    assert!(Profile::from_section("x", &[("diag_log".into(), "true".into())]).diag_log);
    assert!(!Profile::from_section("x", &[("diag_log".into(), "junk".into())]).diag_log);
    let hover = |v: &str| {
        Profile::from_section("x", &[("hover_preview_ms".into(), v.into())]).hover_preview_ms
    };
    assert_eq!(
        (hover("5"), hover("1500"), hover("999999"), hover("junk")),
        (200, 1500, 10000, 2000)
    );
}

#[test]
fn palettes() {
    let (l, d) = (Theme::light(), Theme::dark());
    let all = |t: &Theme| {
        [
            t.background,
            t.surface,
            t.text,
            t.secondary_text,
            t.accent,
            t.selection,
            t.border,
        ]
        .map(format_color)
    };
    assert_eq!(
        all(&l),
        ["#F0F1F3", "#FFFFFF", "#202124", "#50545B", "#1762B8", "#DDEBFA", "#D7D9DD"]
    );
    assert_eq!(
        all(&d),
        ["#252628", "#1C1D1F", "#ECEFF4", "#B8BBC2", "#8ABEFF", "#2D455F", "#41434A"]
    );
    assert_eq!(l.font_size, 10);
    // A partial file keeps the built-in surface; one that sets only a background uses it for the surface.
    assert_eq!(
        Theme::from_ini("x", "[theme]\ndark=false\naccent=#010203\n").surface,
        l.surface
    );
    assert_eq!(
        Theme::from_ini("x", "[theme]\nbackground=#101010\n").surface,
        0x101010
    );
    assert_eq!(
        Theme::from_ini("x", "[theme]\nsurface=#123456\n").surface,
        0x563412
    );
    assert_eq!(Theme::from_ini("dark", &d.to_ini()), d);
}

#[test]
fn legacy_default_themes_are_replaced() {
    let d = tmp("legacy");
    let _fixture_guard = writer::fixture_transaction(&d);
    std::fs::create_dir_all(d.join("themes")).unwrap();
    let old = "[theme]\ndark=true\nmica=true\nbackground=#202020\ntext=#FFFFFF\nsecondary_text=#A0A0A0\naccent=#4CC2FF\n\
               selection=#3A3A3A\nborder=#333333\nfont=Segoe UI Variable Text\nfont_size=9\n";
    let edited = old.replace("#4CC2FF", "#FF0000");
    std::fs::write(d.join("themes/dark.ini"), old).unwrap();
    std::fs::write(d.join("themes/light.ini"), &edited).unwrap();
    Settings::ensure_files(&d);
    assert_eq!(Settings::load_from(&d).theme("dark"), &Theme::dark());
    // The edited one is only stamped with the format.
    assert_eq!(
        std::fs::read_to_string(d.join("themes/light.ini")).unwrap(),
        edited.replace("[theme]\n", "[theme]\nformat=1\n")
    );
    cleanup("legacy");
}

#[test]
fn stock_1_2_1_files_get_the_new_palette_and_edited_ones_stay() {
    let d = tmp("stock121");
    let _fixture_guard = writer::fixture_transaction(&d);
    std::fs::create_dir_all(d.join("themes")).unwrap();
    let [light, dark] = Theme::stock_1_2_1();
    assert!(
        light.contains("background=#F5F5F7\n")
            && light.contains("selection=#D3E9FF\n")
            && light.contains("border=#E4E4E6\n"),
        "{light}"
    );
    assert!(dark.contains("selection=#21374D\n"), "{dark}");
    // Unedited (CRLF too) is migrated; a changed value, a comment, an extra key or a missing key is not.
    std::fs::write(d.join("themes/light.ini"), light.replace('\n', "\r\n")).unwrap();
    std::fs::write(d.join("themes/dark.ini"), &dark).unwrap();
    let kept = [
        ("edited", light.replace("#0A84FF", "#FF0000")),
        ("comment", light.replace("[theme]\n", "[theme]\n; mine\n")),
        (
            "extra",
            light.replace("font_size=10\n", "font_size=10\nwallpaper=x\n"),
        ),
        ("partial", light.replace("border=#E4E4E6\n", "")),
        ("bigger", light.replace("font_size=10", "font_size=12")),
    ];
    for (n, text) in &kept {
        std::fs::write(d.join(format!("themes/{n}.ini")), text).unwrap();
    }
    Settings::ensure_files(&d);
    let s = Settings::load_from(&d);
    assert_eq!(
        (s.theme("light"), s.theme("dark")),
        (&Theme::light(), &Theme::dark())
    );
    for (n, text) in &kept {
        assert_eq!(
            &std::fs::read_to_string(d.join(format!("themes/{n}.ini"))).unwrap(),
            text,
            "{n} untouched"
        );
    }
    cleanup("stock121");
}

#[test]
fn stock_1_4_files_get_the_new_palette_and_edited_ones_stay() {
    let d = tmp("stock14");
    let _fixture_guard = writer::fixture_transaction(&d);
    std::fs::create_dir_all(d.join("themes")).unwrap();
    let [light, dark] = Theme::stock_1_4();
    std::fs::write(d.join("themes/light.ini"), light.replace('\n', "\r\n")).unwrap();
    std::fs::write(d.join("themes/dark.ini"), &dark).unwrap();
    let edited = light.replace("#005FB8", "#FF0000");
    std::fs::write(d.join("themes/mine.ini"), &edited).unwrap();
    Settings::ensure_files(&d);
    let s = Settings::load_from(&d);
    assert_eq!(
        (s.theme("light"), s.theme("dark")),
        (&Theme::light(), &Theme::dark())
    );
    assert_eq!(
        std::fs::read_to_string(d.join("themes/mine.ini")).unwrap(),
        edited,
        "edited untouched"
    );
    cleanup("stock14");
}

#[test]
fn a_persons_theme_keys_always_win() {
    let mine = "[theme]\ndark=false\nmica=false\nbackground=#010101\nsurface=#020202\ntext=#030303\nsecondary_text=#040404\n\
                accent=#050505\nselection=#060606\nborder=#070707\nfont=Comic Sans MS\nfont_size=14\n";
    let t = Theme::from_ini("mine", mine);
    assert_eq!(
        [
            t.background,
            t.surface,
            t.text,
            t.secondary_text,
            t.accent,
            t.selection,
            t.border
        ],
        [0x010101, 0x020202, 0x030303, 0x040404, 0x050505, 0x060606, 0x070707]
    );
    assert_eq!(
        (t.mica, t.font.as_str(), t.font_size),
        (false, "Comic Sans MS", 14)
    );
    // One key set: that key wins, the rest come from the built-in it names.
    let one = Theme::from_ini("one", "[theme]\ndark=true\naccent=#ABCDEF\n");
    assert_eq!(one.accent, parse_color("#ABCDEF").unwrap());
    assert_eq!(
        (one.background, one.selection, one.border),
        (
            Theme::dark().background,
            Theme::dark().selection,
            Theme::dark().border
        )
    );
}

/// settings.ini as 0.1.0 through 0.1.4 wrote it on a first run (their writers are identical).
const SETTINGS_0_1: &str = "[general]\nprofile=default\n\n[profile default]\nstart=shell:::{F874310E-B6B7-47DC-BC84-B9E6B38F5903}\n\
    theme=dark\nview=details\nshow_tree=false\nshow_preview=false\ntree_width=220\npreview_width=360\nshow_hidden=false\n\
    show_extensions=true\nsingle_click=false\nsearch_delay_ms=250\nhover_preview_ms=2000\nunderline_titles=hover\nshow_recent=true\n\
    show_frequent=true\nshow_status=true\npreview_handlers=true\nitem_checkboxes=false\nsearch_system=true\nsearch_archives=false\n\n";
/// A 0.1.x settings.ini after the user's own edits: a profile, a bookmark, a shortcut and a comment.
const SETTINGS_0_1_EDITED: &str = "[profile work]\n; mine\ntheme=sepia\nview=icons\nshow_hidden=true\nbookmark.Repos=C:\\Users\\x\\My Repos\n\n\
    [keys]\ncmd.new_tab=Ctrl+Y\n";
const DARK_0_1: &str = "[theme]\ndark=true\nmica=true\nbackground=#1E1E1E\nsurface=#262626\ntext=#F2F2F7\nsecondary_text=#98989D\n\
    accent=#0A84FF\nselection=#21374D\nborder=#2F2F2F\nfont=Segoe UI Variable Text\nfont_size=10\n\n";
const LIGHT_0_1: &str = "[theme]\ndark=false\nmica=true\nbackground=#F5F5F7\nsurface=#FFFFFF\ntext=#1D1D1F\nsecondary_text=#6E6E73\n\
    accent=#0A84FF\nselection=#D3E9FF\nborder=#E4E4E6\nicon_theme=fluent\nfont=Segoe UI Variable Text\nfont_size=10\n\n";

#[test]
fn v0_1_files_migrate_and_round_trip() {
    // The 0.1 file spells tree/preview widths out; explicit values survive
    // migration (0 = Auto is only the new default).
    let mut expected = Settings::default();
    expected.profiles[0].tree_width = 220;
    expected.profiles[0].preview_width = 360;
    assert_eq!(Settings::from_ini(SETTINGS_0_1), expected);
    let s = Settings::from_ini(
        &format!("{SETTINGS_0_1}{SETTINGS_0_1_EDITED}").replace("profile=default", "profile=work"),
    );
    let work = s.active_profile();
    assert_eq!(
        (
            work.name.as_str(),
            work.theme.as_str(),
            work.view.as_str(),
            work.show_hidden
        ),
        ("work", "sepia", "icons", true)
    );
    assert_eq!(
        work.bookmarks,
        vec![("Repos".to_string(), r"C:\Users\x\My Repos".to_string())]
    );
    assert!(
        !work.restore_tabs && !work.win_e_window && work.extra.is_empty(),
        "keys added after 0.1.x take their defaults"
    );
    assert_eq!(
        (s.format, s.language.as_str(), s.keys.len(), s.extra.len()),
        (FORMAT, "system", 1, 0)
    );
    let text = s.settings_text();
    assert!(text.starts_with("[general]\nformat=1\n"), "{text}");
    assert_eq!(Settings::from_ini(&text), s);

    // Their colors are 1.2.1's built-ins, kept as written (ensure_files replaces an unedited one).
    let [stock_light, stock_dark] = Theme::stock_1_2_1();
    assert_eq!(Theme::from_ini("dark", DARK_0_1).to_ini(), stock_dark);
    let light = Theme::from_ini("light", LIGHT_0_1);
    assert_eq!(
        light,
        Theme {
            icon_theme: Some("fluent".into()),
            ..Theme::from_ini("light", &stock_light)
        }
    );
    assert!(light.to_ini().starts_with("[theme]\nformat=1\n"));
    assert_eq!(Theme::from_ini("light", &light.to_ini()), light);
}

#[test]
fn unknown_keys_and_sections_survive() {
    let text = "[general]\nformat=1\nprofile=default\nlanguage=es\nwindow=max\n\n[profile default]\nview=list\nzoom=3\n\n\
        [keys]\ncmd.future=Ctrl+J\n\n[plugins]\nx=1\n";
    let s = Settings::from_ini(text);
    assert_eq!(
        s.active_profile().extra,
        vec![("zoom".to_string(), "3".to_string())]
    );
    assert_eq!(
        s.keys,
        vec![("cmd.future".to_string(), "Ctrl+J".to_string())]
    );
    let out = s.settings_text();
    for line in ["window=max", "zoom=3", "cmd.future=Ctrl+J", "[plugins]\nx=1"] {
        assert!(out.contains(line), "{line} in {out}");
    }
    assert_eq!(Settings::from_ini(&out), s);

    let t = Theme::from_ini(
        "x",
        "top=1\n[theme]\naccent=#010203\nglass=0.5\n[extra]\nk=v\n",
    );
    let ini = t.to_ini();
    assert!(
        ini.starts_with("top=1\n") && ini.contains("glass=0.5") && ini.contains("[extra]\nk=v"),
        "{ini}"
    );
    assert_eq!(Theme::from_ini("x", &ini), t);
}

#[test]
fn a_theme_names_an_icon_folder_never_a_path_and_keeps_a_sane_font_size() {
    let icon = |v: &str| Theme::from_ini("x", &format!("[theme]\nicon_theme={v}\n")).icon_theme;
    assert_eq!(icon("fluent").as_deref(), Some("fluent"));
    for bad in ["", r"\\host\share", r"..\..\x", "..", r"C:\icons", "a/b", "C:x"] {
        assert_eq!(icon(bad), None, "{bad}");
    }
    let size = |v: &str| Theme::from_ini("x", &format!("[theme]\nfont_size={v}\n")).font_size;
    assert_eq!(
        (size("2000000000"), size("-4"), size("12"), size("junk")),
        (72, 6, 12, Theme::from_ini("x", "").font_size)
    );
}

#[test]
fn a_profile_write_replaces_the_file_and_leaves_no_temp_file() {
    let d = tmp("atomic");
    let f = d.join("a.txt");
    write_atomic(&f, "one").unwrap();
    write_atomic(&f, "two").unwrap();
    assert_eq!(std::fs::read_to_string(&f).unwrap(), "two");
    assert_eq!(std::fs::read_dir(&d).unwrap().count(), 1);
    // A write that cannot land (the target is a folder) keeps what was there and removes its temp file.
    std::fs::create_dir(d.join("dir")).unwrap();
    let failed = write_atomic(&d.join("dir"), "x").unwrap_err();
    assert!(
        failed.to_string().contains("dir"),
        "the error names the file: {failed}"
    );
    let missing = read_settings(&d.join("settings.ini")).unwrap_err();
    assert_eq!(missing.kind(), std::io::ErrorKind::NotFound);
    assert!(
        missing.to_string().contains("settings.ini"),
        "the error names the file: {missing}"
    );
    assert_eq!(std::fs::read_dir(&d).unwrap().count(), 2);
    cleanup("atomic");
}

#[test]
fn newer_formats_are_read_and_not_overwritten() {
    assert_eq!(
        (
            loaded_format(None),
            loaded_format(Some("junk")),
            loaded_format(Some("0")),
            loaded_format(Some(" 7 "))
        ),
        (1, 1, 1, 7)
    );
    let d = tmp("newer");
    let _fixture_guard = writer::fixture_transaction(&d);
    std::fs::create_dir_all(d.join("themes")).unwrap();
    let ini =
        "[general]\nformat=7\nprofile=default\n[profile default]\nview=list\nfont_size=10.5\n";
    let theme = "[theme]\nformat=7\naccent=#010203\nfont_size=10.5\n";
    std::fs::write(d.join("settings.ini"), ini).unwrap();
    std::fs::write(d.join("themes/sepia.ini"), theme).unwrap();
    let s = Settings::load_from(&d);
    assert_eq!(
        (
            s.format,
            s.active_profile().view.as_str(),
            s.theme("sepia").format
        ),
        (7, "list", 7)
    );
    assert_eq!(s.theme("sepia").accent, 0x0003_0201);
    s.save_to(&d).unwrap();
    Settings::ensure_files(&d);
    assert_eq!(
        std::fs::read_to_string(d.join("settings.ini")).unwrap(),
        ini
    );
    assert_eq!(
        std::fs::read_to_string(d.join("themes/sepia.ini")).unwrap(),
        theme
    );
    cleanup("newer");
}

#[test]
fn stamping_keeps_the_rest_of_the_file() {
    assert_eq!(
        stamp_format("\u{feff}[general]\r\n; note\r\nprofile=a\r\n", "general").unwrap(),
        "\u{feff}[general]\r\nformat=1\r\n; note\r\nprofile=a\r\n"
    );
    assert_eq!(
        stamp_format("[profile a]\nview=list\n", "general").unwrap(),
        "[profile a]\nview=list\n[general]\nformat=1\n"
    );
    assert_eq!(stamp_format("", "theme").unwrap(), "[theme]\nformat=1\n");
    assert_eq!(stamp_format("[theme]\nformat=2\n", "theme"), None);
}

#[test]
fn ensure_files_stamps_old_files_once() {
    let d = tmp("stamp");
    let _fixture_guard = writer::fixture_transaction(&d);
    std::fs::create_dir_all(d.join("themes")).unwrap();
    std::fs::write(d.join("settings.ini"), SETTINGS_0_1).unwrap();
    std::fs::write(d.join("themes/sepia.ini"), LIGHT_0_1).unwrap();
    Settings::ensure_files(&d);
    let once = std::fs::read_to_string(d.join("settings.ini")).unwrap();
    assert!(
        once.starts_with("[general]\nformat=1\nprofile=default\n"),
        "{once}"
    );
    assert!(
        std::fs::read_to_string(d.join("themes/sepia.ini"))
            .unwrap()
            .starts_with("[theme]\nformat=1\n")
    );
    Settings::ensure_files(&d);
    assert_eq!(
        std::fs::read_to_string(d.join("settings.ini")).unwrap(),
        once
    );
    assert_eq!(
        Settings::load_from(&d).profiles,
        Settings::from_ini(SETTINGS_0_1).profiles
    );
    cleanup("stamp");
}

#[test]
fn language_defaults_to_system() {
    let d = tmp("lang");
    assert_eq!(Settings::default().language, "system");
    assert_eq!(Settings::load_from(&d).language, "system");
    std::fs::write(
        d.join("settings.ini"),
        "[general]
language=es
",
    )
    .unwrap();
    assert_eq!(Settings::load_from(&d).language, "es");
    cleanup("lang");
}

#[test]
fn ensure_files_leaves_languages_to_the_user() {
    let d = tmp("langfiles");
    let _fixture_guard = writer::fixture_transaction(&d);
    Settings::ensure_files(&d);
    // A copy written here would shadow the built-in text of every later version.
    assert!(d.join("lang").is_dir());
    assert!(!d.join("lang/en.ini").exists() && !d.join("lang/es.ini").exists());
    std::fs::write(d.join("lang/es.ini"), "x").unwrap();
    Settings::ensure_files(&d);
    assert_eq!(std::fs::read_to_string(d.join("lang/es.ini")).unwrap(), "x");
    cleanup("langfiles");
}

#[test]
fn ensure_files_keeps_edits() {
    let d = tmp("ensure");
    let _fixture_guard = writer::fixture_transaction(&d);
    Settings::ensure_files(&d);
    for f in ["settings.ini", "themes/light.ini", "themes/dark.ini"] {
        assert!(d.join(f).exists(), "{f}");
    }
    std::fs::write(d.join("themes/dark.ini"), "[theme]\naccent=#010203\n").unwrap();
    Settings::ensure_files(&d);
    assert_eq!(Settings::load_from(&d).theme("dark").accent, 0x0003_0201);
    cleanup("ensure");
}

// Fuzz-style: seeded junk through the pure parsers. No panic, and the documented invariants hold.
#[test]
fn fuzz_parse_ini_trims_and_splits_on_the_first_equals() {
    for seed in 0..400 {
        fuzz_check(&crate::fuzz::Rng::new(seed).text(crate::fuzz::TOKENS, 80));
    }
}

#[test]
fn fuzz_colors() {
    let mut r = crate::fuzz::Rng::new(7);
    for _ in 0..500 {
        let c = (r.step() & 0xFF_FFFF) as u32;
        assert_eq!(parse_color(&format_color(c)), Some(c));
        fuzz_check(&r.text(crate::fuzz::TOKENS, 4));
    }
}

#[test]
fn folder_options_persists_all_serialized_changes_once() {
    let mut old = Profile::default_profile();
    old.expand_to_folder = Some(true);
    let mut new = old.clone();
    new.density = "gallery".into();
    new.diag_log = true;
    new.show_folder_title = true;
    new.expand_to_folder = None;
    let changes: std::collections::BTreeMap<_, _> = new.changed_keys(&old).into_iter().collect();
    assert_eq!(changes.len(), 4);
    assert_eq!(changes["show_folder_title"], "true");
    assert_eq!(changes["density"], "gallery");
    assert_eq!(changes["diag_log"], "true");
    assert_eq!(changes["expand_to_folder"], "");
    assert!(new.changed_keys(&new).is_empty());
}

#[test]
fn terminal_and_windows_menu_preferences_have_typed_defaults_and_round_trip() {
    let old = Profile::default_profile();
    assert!(!old.collapse_windows_menu);
    assert_eq!(old.terminal, TerminalKind::Auto);
    let absent = Profile::from_section("default", &[]);
    assert!(!absent.collapse_windows_menu);
    assert_eq!(absent.terminal, TerminalKind::Auto);

    for (key, terminal) in [
        ("auto", TerminalKind::Auto),
        ("bash", TerminalKind::Bash),
        ("powershell", TerminalKind::PowerShell),
        ("cmd", TerminalKind::Cmd),
        ("wt", TerminalKind::WindowsTerminal),
    ] {
        let fields = vec![
            ("collapse_windows_menu".into(), "true".into()),
            ("terminal".into(), key.to_ascii_uppercase()),
        ];
        let mut p = Profile::from_section("default", &fields);
        assert!(p.collapse_windows_menu);
        assert_eq!(p.terminal, terminal);
        assert_eq!(terminal.key(), key);
        assert_eq!(Profile::from_section("default", &p.to_section().1), p);
        let changes: std::collections::BTreeMap<_, _> = p.changed_keys(&old).into_iter().collect();
        assert_eq!(changes["collapse_windows_menu"], "true");
        assert_eq!(
            changes.get("terminal").map(String::as_str),
            (terminal != TerminalKind::Auto).then_some(key)
        );
        p.collapse_windows_menu = false;
        p.terminal = TerminalKind::Auto;
        assert_eq!(p, old);
    }
    let invalid = Profile::from_section(
        "default",
        &[
            ("terminal".into(), "C:\\untrusted.exe".into()),
            ("collapse_windows_menu".into(), "junk".into()),
        ],
    );
    assert_eq!(invalid.terminal, TerminalKind::Auto);
    assert!(!invalid.collapse_windows_menu);
}

#[test]
fn corner_radius_changed_keys_are_sparse() {
    let old = Profile::default_profile();
    let mut rounder = old.clone();
    rounder.corner_radius = 6;
    let changes: std::collections::BTreeMap<_, _> =
        rounder.changed_keys(&old).into_iter().collect();
    assert_eq!(changes.len(), 1);
    assert_eq!(changes["corner_radius"], "6");
    // Back to the default unsets the key (empty), it does not write 3.
    let back: std::collections::BTreeMap<_, _> = old.changed_keys(&rounder).into_iter().collect();
    assert_eq!(back.len(), 1);
    assert_eq!(back["corner_radius"], "");
    assert!(old.changed_keys(&old).is_empty());
}

#[test]
fn mac_palettes_are_the_defaults_and_aliases_resolve() {
    let s = Settings::default();
    assert_eq!(s.active_profile().theme, "dark");
    assert_eq!(resolve_theme_name("mac-system", false), "mac-light");
    assert_eq!(resolve_theme_name("MAC-SYSTEM", true), "mac-dark");
    // One palette, one source of truth: the mac-* names alias the defaults.
    assert_eq!(s.theme("mac-light").background, Theme::light().background);
    assert_eq!(s.theme("mac-dark").background, Theme::dark().background);
    for t in [Theme::light(), Theme::dark(), Theme::mac_light(), Theme::mac_dark()] {
        assert!(t.mac_inspired() && t.mica);
        assert_eq!(Theme::from_ini(&t.name, &t.to_ini()), t);
        assert_eq!(
            Theme::from_ini(&t.name, "[theme]\nmica=false\n").background,
            t.background
        );
    }
    // ensure_files writes light/dark only; no new mac-*.ini files are generated.
    let d = tmp("mac-palettes");
    let _fixture_guard = writer::fixture_transaction(&d);
    Settings::ensure_files(&d);
    assert!(d.join("themes/light.ini").exists() && d.join("themes/dark.ini").exists());
    assert!(!d.join("themes/mac-light.ini").exists());
    assert!(!d.join("themes/mac-dark.ini").exists());
    // A user's own edited mac-light.ini is kept and wins over the alias.
    let edited = "[theme]\ndark=false\nmica=false\naccent=#123456\n";
    std::fs::write(d.join("themes/mac-light.ini"), edited).unwrap();
    Settings::ensure_files(&d);
    let t = Settings::load_from(&d).theme("mac-light").clone();
    assert!(!t.mica);
    assert_eq!(t.accent, 0x563412);
    cleanup("mac-palettes");
}

#[test]
fn base_inherits_a_builtin_and_present_keys_override() {
    // Ricky's shape: a few overrides on the Mac-inspired light base, the rest inherited.
    let t = Theme::from_ini(
        "ricky",
        "[theme]\nformat=1\nbase=mac-light\nmica=false\nfont=Geist MiSans UI\nfont_size=10\nbackground=#F5F5F5\naccent=#2563EB\nselection=#DBEAFE\n",
    );
    assert_eq!(t.base.as_deref(), Some("mac-light"));
    assert!(!t.dark && !t.mica);
    assert_eq!(t.font, "Geist MiSans UI");
    assert_eq!(format_color(t.background), "#F5F5F5");
    assert_eq!(format_color(t.accent), "#2563EB");
    // Inherited untouched: surface, text, secondary_text, border.
    assert_eq!(t.surface, Theme::light().surface);
    assert_eq!(t.text, Theme::light().text);
    assert_eq!(t.secondary_text, Theme::light().secondary_text);
    assert_eq!(t.border, Theme::light().border);
    // Round-trips, base included.
    assert_eq!(Theme::from_ini("ricky", &t.to_ini()), t);
    // base=dark inherits the dark palette even without a dark key.
    let d = Theme::from_ini("x", "[theme]\nbase=dark\n");
    assert!(d.dark && d.background == Theme::dark().background);
    // No base: the dark key picks the palette, as before.
    assert_eq!(
        Theme::from_ini("x", "[theme]\ndark=false\n").background,
        Theme::light().background
    );
    // Unknown, custom and self bases are ignored, never read from another file.
    for text in [
        "[theme]\nbase=ricky\ndark=false\n",
        "[theme]\nbase=nope\ndark=false\n",
        "[theme]\nbase=x\ndark=false\n",
    ] {
        let t = Theme::from_ini("x", text);
        assert_eq!(t.base, None, "{text}");
        assert_eq!(t.background, Theme::light().background, "{text}");
    }
    // A theme naming itself as base is a cycle of one: ignored.
    let t = Theme::from_ini("light", "[theme]\nbase=light\ndark=false\n");
    assert_eq!(t.base, None);
}

#[test]
fn stock_1_5_files_get_the_mac_defaults_and_edited_ones_stay() {
    let d = tmp("stock15");
    let _fixture_guard = writer::fixture_transaction(&d);
    std::fs::create_dir_all(d.join("themes")).unwrap();
    let [light, dark] = Theme::stock_1_5();
    std::fs::write(d.join("themes/light.ini"), light.replace('\n', "\r\n")).unwrap();
    std::fs::write(d.join("themes/dark.ini"), &dark).unwrap();
    let edited = light.replace("#245B9C", "#FF0000");
    std::fs::write(d.join("themes/mine.ini"), &edited).unwrap();
    Settings::ensure_files(&d);
    let s = Settings::load_from(&d);
    assert_eq!(
        (s.theme("light"), s.theme("dark")),
        (&Theme::light(), &Theme::dark())
    );
    assert_eq!(
        std::fs::read_to_string(d.join("themes/mine.ini")).unwrap(),
        edited,
        "edited untouched"
    );
    cleanup("stock15");
}

#[test]
fn stock_mac_files_are_removed_and_edited_ones_stay() {
    let d = tmp("stockmac");
    let _fixture_guard = writer::fixture_transaction(&d);
    std::fs::create_dir_all(d.join("themes")).unwrap();
    let [mac_light, mac_dark] = Theme::stock_mac();
    // Unedited 1.5.6-2 files (CRLF tolerated) go; the alias then resolves to the defaults,
    // whose light secondary is the contrast-stepped #50545B, not the stock #52565D.
    std::fs::write(
        d.join("themes/mac-light.ini"),
        mac_light.replace('\n', "\r\n"),
    )
    .unwrap();
    std::fs::write(d.join("themes/mac-dark.ini"), &mac_dark).unwrap();
    Settings::ensure_files(&d);
    assert!(!d.join("themes/mac-light.ini").exists());
    assert!(!d.join("themes/mac-dark.ini").exists());
    let s = Settings::load_from(&d);
    assert_eq!(s.theme("mac-light"), &Theme::light());
    assert_eq!(format_color(s.theme("mac-light").secondary_text), "#50545B");
    assert_eq!(s.theme("mac-dark"), &Theme::dark());
    // The light/dark files on disk hold the full Mac-inspired defaults, ready to edit.
    assert_eq!(
        std::fs::read_to_string(d.join("themes/light.ini")).unwrap(),
        Theme::light().to_ini()
    );
    assert_eq!(
        std::fs::read_to_string(d.join("themes/dark.ini")).unwrap(),
        Theme::dark().to_ini()
    );
    // An edited mac file is the user's asset: kept byte for byte, still wins over the alias.
    let edited = mac_light.replace("#1762B8", "#FF0000");
    std::fs::write(d.join("themes/mac-light.ini"), &edited).unwrap();
    Settings::ensure_files(&d);
    assert_eq!(
        std::fs::read_to_string(d.join("themes/mac-light.ini")).unwrap(),
        edited
    );
    assert_eq!(
        format_color(Settings::load_from(&d).theme("mac-light").accent),
        "#FF0000"
    );
    cleanup("stockmac");
}

#[test]
fn inherited_theme_save_is_sparse_and_keeps_explicit_pins() {
    let t = Theme::from_ini(
        "mine",
        "[theme]\nbase=light\naccent=#112233\ntext=#202124\nsurface=invalid\nfont_size=invalid\n",
    );
    let saved = t.to_ini();
    assert!(saved.contains("accent=#112233\n"));
    assert!(saved.contains("text=#202124\n")); // explicitly pinned at its present base value
    for inherited in ["surface=", "background=", "font_size=", "dark=", "mica="] {
        assert!(!saved.contains(inherited), "{saved}");
    }
    assert_eq!(Theme::from_ini("mine", &saved), t);
    let mut edited = t;
    edited.surface = 0xAABBCC;
    let saved = edited.to_ini();
    assert!(saved.contains("surface=#CCBBAA\n"));
    assert_eq!(Theme::from_ini("mine", &saved).surface, edited.surface);
}

#[test]
fn theme_palette_and_legacy_surface_precedence() {
    let named = Theme::from_ini("LIGHT", "[theme]\nmica=false\n");
    assert!(!named.dark);
    assert_eq!(named.background, Theme::light().background);
    let explicit = Theme::from_ini("mac-light", "[theme]\ndark=true\n");
    assert!(explicit.dark);
    assert_eq!(explicit.background, Theme::dark().background);
    let legacy = Theme::from_ini("custom", "[theme]\ndark=false\nbackground=#112233\n");
    assert_eq!(legacy.surface, legacy.background);
    let inherited = Theme::from_ini(
        "custom",
        "[theme]\nbase=light\nbackground=#112233\nsurface=#445566\n",
    );
    assert_eq!(format_color(inherited.surface), "#445566");
}

#[test]
fn targeted_settings_transaction_preserves_unknown_keys_comments_and_format() {
    let d = tmp("edit-keys");
    let _fixture_guard = writer::fixture_transaction(&d);
    let path = d.join("settings.ini");
    let before = "[general]\r\nformat=1\r\n; retained\r\nlanguage=en\r\n[profile p]\r\nnewer_key=abc\r\n[other]\r\ncustom=1\r\n[keys]\r\nCMD.New_Tab=Ctrl+T\r\n";
    std::fs::write(&path, before).unwrap();
    edit_keys(
        &d,
        &[
            ("general", "language", Some("zh")),
            ("profile p", "theme", Some("light")),
            ("keys", "cmd.new_tab", None),
        ],
    )
    .unwrap();
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(
        text.contains("; retained\r\n")
            && text.contains("newer_key=abc\r\n")
            && text.contains("custom=1\r\n")
    );
    assert_eq!(Settings::load_from(&d).language, "zh");
    assert!(Settings::load_from(&d).keys.is_empty());
    let future = text.replace("format=1", "format=999");
    std::fs::write(&path, &future).unwrap();
    assert!(edit_keys(&d, &[("general", "language", Some("es"))]).is_err());
    assert_eq!(std::fs::read_to_string(&path).unwrap(), future);
    cleanup("edit-keys");
}

#[test]
fn changing_font_keeps_sparse_theme_and_rejects_an_external_font_change() {
    let d = tmp("font-only");
    let _fixture_guard = writer::fixture_transaction(&d);
    std::fs::create_dir_all(d.join("themes")).unwrap();
    let path = d.join("themes/personal.ini");
    std::fs::write(
        &path,
        "[theme]\nformat=1\nbase=light\n; keep\naccent=#224466\n[extra]\nkey=value\n",
    )
    .unwrap();
    let t = Settings::load_from(&d).theme("personal").clone();
    edit_theme_font(&d, &t, "Segoe UI", 12).unwrap();
    let now = std::fs::read_to_string(&path).unwrap();
    assert!(
        now.contains("; keep\n")
            && now.contains("base=light\n")
            && now.contains("accent=#224466\n")
            && now.contains("key=value\n")
    );
    assert!(!now.contains("surface=") && !now.contains("background="));
    assert_eq!(Settings::load_from(&d).theme("personal").font_size, 12);
    assert!(edit_theme_font(&d, &t, "Arial", 14).is_err());
    assert_eq!(std::fs::read_to_string(&path).unwrap(), now);
    cleanup("font-only");
}

#[test]
fn edit_keys_no_op_pure_delete_and_injection_write_nothing() {
    let d = tmp("edit-keys-noop");
    let _fixture_guard = writer::fixture_transaction(&d);
    let path = d.join("settings.ini");
    // Pure deletion from a missing file creates nothing.
    edit_keys(&d, &[("keys", "cmd.new_tab", None)]).unwrap();
    assert!(!path.exists());
    // Same value and absent-key deletion leave the bytes exactly as they are
    // (no trailing-newline normalization proves no rewrite happened).
    let before = "[general]\nlanguage=en";
    std::fs::write(&path, before).unwrap();
    edit_keys(&d, &[("general", "language", Some("en"))]).unwrap();
    edit_keys(&d, &[("general", "absent", None)]).unwrap();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), before);
    // Injection through section, key or value is refused, file untouched.
    for edits in [
        vec![("general]\n[profile x", "language", Some("es"))],
        vec![("general", "language\n[profile x]\ntheme", Some("es"))],
        vec![("general", "language", Some("es\ntheme=dark"))],
        vec![("general", "#language", Some("es"))],
        vec![("general", ";language", Some("es"))],
        vec![("general", "language=es", Some("fr"))],
        vec![("general", "[language", Some("es]"))],
    ] {
        assert!(edit_keys(&d, &edits).is_err(), "{edits:?}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), before);
    }
    // A pure deletion never clears a damaged file.
    let damaged = b"hello world\nfoo=bar\n";
    std::fs::write(&path, damaged).unwrap();
    edit_keys(&d, &[("keys", "cmd.new_tab", None)]).unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), damaged);
    cleanup("edit-keys-noop");
}

#[test]
fn edit_keys_punctuation_bookmarks_delete_and_read_back() {
    let d = tmp("edit-keys-punct");
    let _fixture_guard = writer::fixture_transaction(&d);
    let path = d.join("settings.ini");
    // Labels and a profile name carrying every mark `parse_ini` only treats
    // specially at a line's start or as a whole `[...]` line.
    let labels = ["Report #1", "中文 报告 [草稿];v2", "#置顶", ";备忘", "[草稿] notes", "尾巴 ]"];
    let mut before = String::from(
        "[general]\nformat=1\nprofile=work #1\n[profile work #1]\n; keep me\nview=details\n",
    );
    for label in labels {
        before.push_str(&format!("bookmark.{label}=C:\\target\n"));
    }
    before.push_str("[profile other]\nbookmark.Report #1=C:\\other\n");
    std::fs::write(&path, &before).unwrap();
    assert_eq!(
        Settings::load_from(&d).active_profile().bookmarks.len(),
        labels.len()
    );
    for label in labels {
        let key = format!("bookmark.{label}");
        edit_keys(&d, &[("profile work #1", &key, None)]).unwrap();
        assert!(
            !Settings::load_from(&d)
                .active_profile()
                .bookmarks
                .iter()
                .any(|(l, _)| l == label),
            "{label} still loaded after deletion"
        );
    }
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(
        text.contains("; keep me\n") && text.contains("view=details\n"),
        "{text}"
    );
    // The same label in another profile is untouched.
    let s = Settings::load_from(&d);
    let other = s.profiles.iter().find(|p| p.name == "other").unwrap();
    assert_eq!(
        other.bookmarks,
        [("Report #1".to_string(), "C:\\other".to_string())]
    );
    // Writing such keys reads back, a value ending in `]` included: the
    // `bookmark.` prefix keeps the line from opening with `[`.
    edit_keys(
        &d,
        &[
            ("profile work #1", "bookmark.Report #1", Some("C:\\foo[1]")),
            ("profile work #1", "bookmark.中文 报告", Some("C:\\报告")),
        ],
    )
    .unwrap();
    // New keys land right under the header, so the second write reads first.
    assert_eq!(
        Settings::load_from(&d).active_profile().bookmarks,
        [
            ("中文 报告".to_string(), "C:\\报告".to_string()),
            ("Report #1".to_string(), "C:\\foo[1]".to_string()),
        ]
    );
    // A key or section name opening with a mark reads back too, written
    // inside `[...]` or before the first `=`; only the `[`-key with a
    // `]`-ending value (a forged header, refused below) does not.
    edit_keys(
        &d,
        &[
            ("odd; [x]=y #z", "k#1; [a]", Some("v")),
            ("profile a]b[c;d#e=f", "theme", Some("light")),
            ("profile work #1", "[draft] notes", Some("v1")),
            ("profile work #1", "[a", Some("b")),
        ],
    )
    .unwrap();
    let sections = parse_ini(&std::fs::read_to_string(&path).unwrap());
    assert!(
        sections.iter().any(|(n, k)| n == "odd; [x]=y #z"
            && k == &[("k#1; [a]".to_string(), "v".to_string())]),
        "{sections:?}"
    );
    assert!(
        Settings::load_from(&d).profiles.iter().any(|p| p.name == "a]b[c;d#e=f"),
        "punctuation profile name did not read back"
    );
    let work = sections.iter().find(|(n, _)| n == "profile work #1").unwrap();
    assert!(work.1.contains(&("[draft] notes".to_string(), "v1".to_string())));
    assert!(work.1.contains(&("[a".to_string(), "b".to_string())));
    edit_keys(&d, &[("profile work #1", "[draft] notes", None)]).unwrap();
    // What cannot read back is refused, file untouched: a comment-opening
    // or `=`-carrying key, edge whitespace, a control, and the forged
    // header a `[`-key with a `]`-ending value would write.
    let before = std::fs::read_to_string(&path).unwrap();
    for edits in [
        vec![("profile work #1", "#x", None)],
        vec![("profile work #1", ";x", Some("v"))],
        vec![("profile work #1", "a=b", None)],
        vec![("profile work #1", " x", Some("v"))],
        vec![("profile work #1", "x ", Some("v"))],
        vec![("profile work #1", "a\tb", Some("v"))],
        vec![("profile work #1", "[a", Some("b]"))],
        vec![("profile work #1", "[a", Some("b] "))],
        vec![("profile work #1", "[a]", Some("]"))],
        vec![("", "x", Some("v"))],
        vec![(" x", "x", Some("v"))],
        vec![("a\tb", "x", Some("v"))],
        vec![("profile work #1", "x", Some("v\n[general]\nprofile=other"))],
    ] {
        assert!(edit_keys(&d, &edits).is_err(), "{edits:?}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), before);
    }
    cleanup("edit-keys-punct");
    // A refused deletion (a newer format) leaves the file and the loaded
    // bookmark as they were, so the caller keeps its row.
    let d = tmp("edit-keys-punct-future");
    let _fixture_guard = writer::fixture_transaction(&d);
    let path = d.join("settings.ini");
    let future = "[general]\nformat=999\nprofile=default\n[profile default]\nbookmark.Report #1=C:\\reports\n";
    std::fs::write(&path, future).unwrap();
    assert!(edit_keys(&d, &[("profile default", "bookmark.Report #1", None)]).is_err());
    assert_eq!(std::fs::read_to_string(&path).unwrap(), future);
    assert_eq!(
        Settings::load_from(&d).active_profile().bookmarks,
        [("Report #1".to_string(), "C:\\reports".to_string())]
    );
    cleanup("edit-keys-punct-future");
}

#[test]
fn mac_alias_font_edit_lands_in_the_aliased_file() {
    let d = tmp("font-mac-alias");
    let _fixture_guard = writer::fixture_transaction(&d);
    // No mac-light.ini of its own: the alias edits light.ini, creating no
    // mac-light.ini that would shadow the alias.
    edit_theme_font(&d, &Theme::mac_light(), "Segoe UI", 12).unwrap();
    assert!(!d.join("themes/mac-light.ini").exists());
    let light = std::fs::read_to_string(d.join("themes/light.ini")).unwrap();
    assert!(light.contains("font=Segoe UI") && light.contains("font_size=12"));
    assert_eq!(Settings::load_from(&d).theme("mac-light").font_size, 12);
    // An edited mac-light.ini present on disk is the authority instead.
    let mac = "[theme]\nformat=1\nbase=light\naccent=#224466\nfont=Segoe UI\nfont_size=12\n";
    std::fs::write(d.join("themes/mac-light.ini"), mac).unwrap();
    let t = Settings::load_from(&d).theme("mac-light").clone();
    assert_eq!(t.name, "mac-light");
    edit_theme_font(&d, &t, "Arial", 14).unwrap();
    let now = std::fs::read_to_string(d.join("themes/mac-light.ini")).unwrap();
    assert!(now.contains("font=Arial") && now.contains("accent=#224466"));
    assert_eq!(
        std::fs::read_to_string(d.join("themes/light.ini")).unwrap(),
        light
    );
    cleanup("font-mac-alias");
}

#[test]
fn context_menu_presentation_preferences_are_independent_and_default_off() {
    let default = Profile::default_profile();
    for fields in [
        Vec::new(),
        vec![
            ("context_menu_view".into(), "bad".into()),
            ("context_menu_sort".into(), "bad".into()),
        ],
    ] {
        let p = Profile::from_section("default", &fields);
        assert!(!p.context_menu_view);
        assert!(!p.context_menu_sort);
    }
    for show_view in [false, true] {
        for show_sort in [false, true] {
            let mut p = default.clone();
            p.context_menu_view = show_view;
            p.context_menu_sort = show_sort;
            assert_eq!(Profile::from_section("default", &p.to_section().1), p);
            let changes: std::collections::BTreeMap<_, _> =
                p.changed_keys(&default).into_iter().collect();
            assert_eq!(
                changes.get("context_menu_view").map(String::as_str),
                show_view.then_some("true")
            );
            assert_eq!(
                changes.get("context_menu_sort").map(String::as_str),
                show_sort.then_some("true")
            );
            assert!(!default.context_menu_view);
            assert!(!default.context_menu_sort);
        }
    }
}

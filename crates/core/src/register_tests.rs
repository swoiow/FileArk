use windows::Win32::System::Registry::RegDeleteTreeW;

use super::*;

fn test_base(tag: &str) -> (String, HSTRING) {
    let root = format!(r"Software\rexplorer-test-{}-{tag}", std::process::id());
    (format!(r"{root}\Classes"), HSTRING::from(root))
}

fn cleanup(root: &HSTRING) {
    let _ = unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, root) };
}

#[test]
fn register_and_unregister_under_test_base() {
    let (base, root) = test_base("a");
    let exe = Path::new(r"C:\x\rexplorer.exe");
    register(&base, exe).unwrap();
    assert!(is_registered(&base, exe));
    assert_eq!(
        read_default(&command_key(&base, "Directory")).as_deref(),
        Some(r#""C:\x\rexplorer.exe" "%1""#)
    );
    let verb = HSTRING::from(format!(
        r"{base}\CLSID\{EXPLORER_CLSID}\shell\opennewwindow\command"
    ));
    assert_eq!(
        read_default(&verb).as_deref(),
        Some(r#""C:\x\rexplorer.exe""#)
    );
    unregister(&base).unwrap();
    assert!(!is_registered(&base, exe));
    // The keys emptied above the commands go too; the base stays.
    assert!(!key_exists(&format!(r"{base}\CLSID")) && !key_exists(&format!(r"{base}\Folder")));
    assert!(key_exists(&base));
    cleanup(&root);
}

#[test]
fn register_refuses_foreign_override() {
    let (base, root) = test_base("b");
    set_sz(
        &command_key(&base, "Folder"),
        PCWSTR::null(),
        r"C:\other.exe %1",
    )
    .unwrap();
    assert!(register(&base, Path::new(r"C:\x\rexplorer.exe")).is_err());
    assert!(read_default(&command_key(&base, "Directory")).is_none());
    cleanup(&root);
}

#[test]
fn register_refuses_a_key_with_only_other_values() {
    let (base, root) = test_base("d");
    let key = command_key(&base, "Folder");
    set_sz(&key, w!("DelegateExecute"), "{GUID}").unwrap();
    assert!(register(&base, Path::new(r"C:\x\rexplorer.exe")).is_err());
    assert!(read_default(&command_key(&base, "Directory")).is_none());
    // Unregister must not delete a key that is not ours.
    unregister(&base).unwrap();
    assert!(key_exists(&format!(r"{base}\Folder\shell\open\command")));
    cleanup(&root);
}

#[test]
fn unregister_keeps_other_values_in_our_key() {
    let (base, root) = test_base("e");
    let exe = Path::new(r"C:\x\rexplorer.exe");
    register(&base, exe).unwrap();
    let key = command_key(&base, "Folder");
    set_sz(&key, w!("Extra"), "keep").unwrap();
    unregister(&base).unwrap();
    assert!(read_default(&key).is_none());
    assert!(key_exists(&format!(r"{base}\Folder\shell\open\command")));
    cleanup(&root);
}

#[test]
fn raw_values_round_trip_any_type() {
    let (base, root) = test_base("raw");
    let key = HSTRING::from(format!(r"{base}\k"));
    let (ty, data) = dword(1);
    set_raw(&key, w!("NoModify"), ty, &data).unwrap();
    assert_eq!(read_raw(&key, w!("NoModify")), Some(dword(1)));
    assert_eq!(
        read_sz(&key, w!("NoModify")),
        None,
        "a DWORD is not read as a string"
    );
    set_sz(&key, w!("Name"), "rexplorer").unwrap();
    assert_eq!(read_raw(&key, w!("Name")), Some(sz("rexplorer")));
    let (t, d) = read_raw(&key, w!("Name")).unwrap();
    assert_eq!(
        (show_raw(t, &d), show_raw(ty, &data)),
        ("rexplorer".to_string(), "1".to_string())
    );
    set_raw(&key, w!("Empty"), REG_SZ.0, &[]).unwrap();
    assert!(
        read_raw(&key, w!("Empty"))
            .is_some_and(|(t, d)| t == REG_SZ.0 && show_raw(t, &d).is_empty())
    );
    delete_value(&key, w!("NoModify")).unwrap();
    delete_value(&key, w!("NoModify")).unwrap();
    assert_eq!(read_raw(&key, w!("NoModify")), None);
    delete_value(&HSTRING::from(format!(r"{base}\missing")), w!("x")).unwrap();
    cleanup(&root);
}

#[test]
fn is_ours_needs_a_rexplorer_exe_file() {
    let exe = Path::new(r"C:\Users\u\AppData\Local\Programs\rexplorer\rexplorer.exe");
    let mut ours: Vec<String> = writes(REAL_BASE, exe)
        .into_iter()
        .map(|(_, _, v)| v)
        .filter(|v| !v.is_empty())
        .collect();
    // App Paths' default and DisplayIcon (bare path), UninstallString, and other spellings of a path to it.
    let e = exe.display();
    ours.extend([e.to_string(), format!(r#""{e}" --uninstall --quiet"#), format!("{e} %1")]);
    ours.extend([r"C:/x/REXPLORER.EXE", "rexplorer.exe"].map(String::from));
    // An exe registered under the name it was downloaded as.
    ours.extend(
        [
            r#""C:\Users\u\Downloads\rexplorer (1).exe" "%1""#,
            r"C:\x\rexplorer-0.2.0.exe",
            r"C:\x\rexplorer-1.1.0-x64.exe",
        ]
        .map(String::from),
    );
    for v in &ours {
        assert!(is_ours(v), "{v}");
    }
    for v in [
        r#""C:\Program Files\BetterExplorer\BetterExplorer.exe" "%1""#,
        r"C:\x\myrexplorer.exe",
        r"C:\rexplorer-old\other.exe",
        r"C:\rexplorer\rexplorer.exe.bak",
        r"C:\x\rexplorer.cmd",
        "rexplorer",
        "",
    ] {
        assert!(!is_ours(v), "{v}");
    }
}

#[test]
fn unregister_leaves_foreign_overrides() {
    let (base, root) = test_base("c");
    let exe = Path::new(r"C:\x\rexplorer.exe");
    register(&base, exe).unwrap();
    let drive = command_key(&base, "Drive");
    set_sz(&drive, PCWSTR::null(), r"C:\other.exe %1").unwrap();
    unregister(&base).unwrap();
    assert!(!is_registered(&base, exe));
    assert_eq!(read_default(&drive).as_deref(), Some(r"C:\other.exe %1"));
    cleanup(&root);
}

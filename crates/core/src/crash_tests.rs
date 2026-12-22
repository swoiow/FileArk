use super::*;

#[test]
fn command_line_quotes_parts() {
    let v = command_line(
        Path::new(r"C:\a b\x.exe"),
        &["--recover".into(), r"C:\p q".into()],
    );
    assert_eq!(*v.last().unwrap(), 0);
    let s = String::from_utf16(&v[..v.len() - 1]).unwrap();
    assert_eq!(s, r#""C:\a b\x.exe" "--recover" "C:\p q""#);
}

#[test]
fn command_line_round_trips_through_argv() {
    let args: Vec<String> =
        [r"C:\", r"D:\a b\", r#"x"y"#, r#"a\"b"#, r"a\\b", "", r"\\server\share\"]
            .map(String::from)
            .into();
    let v = command_line(Path::new(r"C:\a b\x.exe"), &args);
    let mut n = 0;
    let argv = unsafe { windows::Win32::UI::Shell::CommandLineToArgvW(PCWSTR(v.as_ptr()), &mut n) };
    let got: Vec<String> = (0..n as usize)
        .map(|i| unsafe { (*argv.add(i)).to_string().unwrap() })
        .collect();
    unsafe {
        windows::Win32::Foundation::LocalFree(Some(windows::Win32::Foundation::HLOCAL(argv as _)))
    };
    assert_eq!(got[0], r"C:\a b\x.exe");
    assert_eq!(&got[1..], &args[..]);
}

#[test]
fn only_the_newest_dumps_are_kept() {
    let names: Vec<PathBuf> = [
        "rexplorer-00000000100-7.dmp",
        "rexplorer-00000000200-3.dmp",
        "rexplorer-00000000300-9.dmp",
    ]
    .map(PathBuf::from)
    .into();
    assert_eq!(excess(&names, 2), &names[..1]);
    assert!(excess(&names, 3).is_empty());
    assert!(excess(&names[..1], 9).is_empty());
}

#[test]
fn only_our_own_dumps_are_listed() {
    let dir = std::env::temp_dir().join(format!("rexplorer-dumps-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    for name in [
        "rexplorer-00000000200-1.dmp",
        "rexplorer-00000000100-1.DMP",
        "rexplorer-00000000100-1.txt",
        "other.dmp",
    ] {
        std::fs::write(dir.join(name), b"").unwrap();
    }
    let names: Vec<_> = dumps(&dir)
        .iter()
        .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
        .collect();
    assert_eq!(
        names,
        ["rexplorer-00000000100-1.DMP", "rexplorer-00000000200-1.dmp"]
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn state_round_trips() {
    let dir = std::env::temp_dir().join(format!("rexplorer-crash-{}", std::process::id()));
    let p = dir.join("sub").join("last-folder.txt");
    save_state_to(&p, "shell:MyComputerFolder");
    assert_eq!(
        read_state_from(&p).as_deref(),
        Some("shell:MyComputerFolder")
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn second_crash_within_the_guard_goes_to_explorer() {
    assert_eq!(should_relaunch(None, 1000, 60), ((1, 1000), true));
    assert_eq!(
        should_relaunch(Some((1, 1000)), 1030, 60),
        ((2, 1030), false)
    );
    assert_eq!(
        should_relaunch(Some((2, 1030)), 1031, 60),
        ((3, 1031), false)
    );
    // Outside the window the count starts again.
    assert_eq!(
        should_relaunch(Some((1, 1000)), 1060, 60),
        ((1, 1060), true)
    );
}

#[test]
fn log_appends_lines_and_restarts_when_full() {
    let dir = std::env::temp_dir().join(format!("rexplorer-log-{}", std::process::id()));
    let p = dir.join("rexplorer.log");
    log_to(&p, "one");
    log_to(&p, "two");
    let text = std::fs::read_to_string(&p).unwrap();
    assert_eq!(
        text.lines().map(|l| l.split_once(' ').unwrap().1).collect::<Vec<_>>(),
        ["one", "two"]
    );
    std::fs::write(&p, vec![b'x'; LOG_MAX as usize + 1]).unwrap();
    log_to(&p, "three");
    assert!(std::fs::read_to_string(&p).unwrap().ends_with(" three\n"));
    assert!(
        std::fs::metadata(&p).unwrap().len() < 100,
        "a full log starts again"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

fn sample_record() -> SehRecord {
    let mut module = [0u16; 260];
    for (d, s) in module.iter_mut().zip(r"C:\x\bad.dll".encode_utf16()) {
        *d = s;
    }
    SehRecord {
        code: 0xC000_0005,
        address: 0x7FF0_0000_1234,
        module_base: 0x7FF0_0000_0000,
        thread: 42,
        time: 0,
        module,
        ..SEH_EMPTY
    }
}

#[test]
fn seh_record_round_trips_into_a_report() {
    let r = parse_seh(seh_bytes(&sample_record())).expect("own bytes parse");
    let text = seh_report(&r);
    assert_eq!(
        text,
        format!(
            "rexplorer {}\nexception 0xC0000005 (access violation) at 0x00007FF000001234\nmodule: C:\\x\\bad.dll+0x1234\nthread 42\ntime 1970-01-01 00:00:00 UTC\n",
            env!("CARGO_PKG_VERSION")
        )
    );
    let unresolved = SehRecord {
        code: 0x1234,
        module_base: 0,
        ..sample_record()
    };
    assert!(
        seh_report(&unresolved).contains("exception 0x00001234 at"),
        "an unknown code has no name"
    );
    assert!(seh_report(&unresolved).contains("module: not resolved"));
    assert!(
        parse_seh(&[]).is_none(),
        "an empty record (a run that did not crash) is no report"
    );
    assert_eq!(
        utc(u64::MAX),
        u64::MAX.to_string(),
        "a bad time falls back to the number, no overflow"
    );
    assert!(parse_seh(&seh_bytes(&sample_record())[1..]).is_none());
}

#[test]
fn a_clean_exit_removes_its_open_record_once() {
    let dir = std::env::temp_dir().join(format!("rexplorer-seh-exit-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("rexplorer-00000000100-1.seh");
    let h = unsafe {
        CreateFileW(
            &HSTRING::from(path.as_os_str()),
            GENERIC_WRITE.0,
            FILE_SHARE_MODE(0),
            None,
            CREATE_NEW,
            FILE_ATTRIBUTE_NORMAL,
            None,
        )
    }
    .unwrap();
    let slot = AtomicIsize::new(h.0 as isize);
    close_and_remove(&slot, &path);
    assert!(!path.exists() && slot.load(Ordering::SeqCst) == 0);
    // Taken already (by the crash path, or a second call): nothing more is closed or deleted.
    std::fs::write(&path, b"").unwrap();
    close_and_remove(&slot, &path);
    assert!(path.exists());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn seh_records_become_reports_and_are_removed() {
    let dir = std::env::temp_dir().join(format!("rexplorer-seh-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    std::fs::write(
        dir.join("rexplorer-00000000100-1.seh"),
        seh_bytes(&sample_record()),
    )
    .unwrap();
    std::fs::write(dir.join("rexplorer-00000000200-1.seh"), b"").unwrap();
    std::fs::write(
        dir.join("rexplorer-00000000300-1.seh"),
        seh_bytes(&sample_record()),
    )
    .unwrap();
    std::fs::write(dir.join("rexplorer-00000000300-1.txt"), "panic report").unwrap();
    let mut big = seh_bytes(&sample_record()).to_vec();
    big.resize(1 << 20, 0);
    std::fs::write(dir.join("rexplorer-00000000400-1.seh"), big).unwrap();
    convert_seh_records(&dir);
    assert!(
        !dir.join("rexplorer-00000000400-1.txt").exists(),
        "a file of another size is no record"
    );
    assert!(
        std::fs::read_to_string(dir.join("rexplorer-00000000100-1.txt"))
            .unwrap()
            .contains("access violation")
    );
    assert!(
        !dir.join("rexplorer-00000000200-1.txt").exists(),
        "an empty record makes no report"
    );
    assert_eq!(
        std::fs::read_to_string(dir.join("rexplorer-00000000300-1.txt")).unwrap(),
        "panic report"
    );
    let left = std::fs::read_dir(&dir)
        .unwrap()
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x == "seh"))
        .count();
    assert_eq!(left, 0);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn recoveries_are_counted_in_the_file() {
    let dir = std::env::temp_dir().join(format!("rexplorer-crash-count-{}", std::process::id()));
    let p = dir.join("crash-count.txt");
    assert!(record_recovery_at(&p, 60));
    assert!(!record_recovery_at(&p, 60));
    let _ = std::fs::remove_file(&p);
    assert!(
        record_recovery_at(&p, 60),
        "a clean start (file removed) resets the count"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

use super::*;

#[test]
fn terminal_params_escape_semicolons_and_refuse_quotes() {
    assert_eq!(wt_params(r"C:\a b").as_deref(), Some(r#"-d "C:\a b""#));
    assert_eq!(
        wt_params(r"C:\a;calc").as_deref(),
        Some(r#"-d "C:\a\;calc""#),
        "a ; would start a second command"
    );
    assert_eq!(
        wt_params(r"C:\").as_deref(),
        Some(r#"-d "C:\\""#),
        "the root keeps its closing quote"
    );
    assert_eq!(wt_params(r#"C:\a" ; calc"#), None);
    assert_eq!(wt_params("C:\\a\nb"), None);
}

#[test]
fn claim_is_exclusive() {
    // A group of its own: the real one is taken whenever a rexplorer window is open on this PC.
    let group = 0x7E57_0000 | std::process::id() as usize;
    let a = claim_group(group);
    assert!(a.is_some());
    assert!(claim_group(group).is_none());
    drop(a);
    assert!(claim_group(group).is_some());
}

#[test]
fn receive_round_trip() {
    let s = "path=C:\\x\nnewtab=1\n";
    let wide: Vec<u16> = s.encode_utf16().chain(Some(0)).collect();
    let mut cds = COPYDATASTRUCT {
        dwData: COPYDATA_MAGIC,
        cbData: (wide.len() * 2) as u32,
        lpData: wide.as_ptr() as *mut _,
    };
    let lp = LPARAM(&cds as *const _ as isize);
    assert_eq!(receive(lp).as_deref(), Some(s));
    cds.dwData = 1;
    assert_eq!(receive(LPARAM(&cds as *const _ as isize)), None);
}

/// The budget script reads these three properties (#48): the first paint is kept, each load adds one.
#[test]
fn budget_signals_keep_the_first_paint_and_count_loads() {
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW,
        DestroyWindow,
        HWND_MESSAGE,
        WINDOW_EX_STYLE,
        WINDOW_STYLE,
    };
    let h = unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("STATIC"),
            PCWSTR::null(),
            WINDOW_STYLE(0),
            0,
            0,
            0,
            0,
            Some(HWND_MESSAGE),
            None,
            None,
            None,
        )
    }
    .unwrap();
    let read = |name| unsafe { GetPropW(h, name) }.0 as usize;
    assert_eq!((read(PAINTED_PROP), read(LOADS_PROP)), (0, 0));
    signal_painted(h);
    let first = read(PAINTED_PROP);
    assert!(first > 0);
    std::thread::sleep(std::time::Duration::from_millis(30));
    signal_painted(h);
    assert_eq!(read(PAINTED_PROP), first, "a later paint does not move it");
    signal_loaded(h);
    signal_loaded(h);
    assert_eq!(read(LOADS_PROP), 2);
    assert!(read(LOAD_TICK_PROP) >= first);
    signal_slowest(h, 0, 0x0111_0000_0007);
    assert_eq!(
        (read(SLOWEST_PROP), read(SLOWEST_MSG_PROP)),
        (1, 0x0111_0000_0007),
        "0 ms reads as 1, not as unset"
    );
    signal_slowest(h, 140, 0x8001_0000_0003);
    assert_eq!(
        (read(SLOWEST_PROP), read(SLOWEST_MSG_PROP)),
        (140, 0x8001_0000_0003)
    );
    let _ = unsafe { DestroyWindow(h) };
}

#[test]
fn send_waits_out_a_busy_receiver() {
    use std::sync::atomic::{AtomicBool, Ordering};

    use windows::Win32::Foundation::LRESULT;
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW,
        DefWindowProcW,
        DispatchMessageW,
        GetMessageW,
        HWND_MESSAGE,
        MSG,
        PostMessageW,
        PostQuitMessage,
        RegisterClassW,
        WINDOW_EX_STYLE,
        WINDOW_STYLE,
        WM_CLOSE,
        WM_DESTROY,
        WNDCLASSW,
    };
    static FIRST: AtomicBool = AtomicBool::new(true);
    unsafe extern "system" fn busy(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        match m {
            // Longer than the first send waits, so only the retry gets an answer.
            WM_COPYDATA if FIRST.swap(false, Ordering::Relaxed) => {
                std::thread::sleep(std::time::Duration::from_secs(4));
                LRESULT(1)
            }
            WM_COPYDATA => LRESULT(1),
            WM_DESTROY => {
                unsafe { PostQuitMessage(0) };
                LRESULT(0)
            }
            _ => unsafe { DefWindowProcW(h, m, w, l) },
        }
    }
    let (tx, rx) = std::sync::mpsc::channel();
    let thread = std::thread::spawn(move || unsafe {
        let class = w!("RexplorerBusyReceiverTest");
        RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(busy),
            lpszClassName: class,
            ..Default::default()
        });
        let h = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            class,
            PCWSTR::null(),
            WINDOW_STYLE(0),
            0,
            0,
            0,
            0,
            Some(HWND_MESSAGE),
            None,
            None,
            None,
        )
        .unwrap();
        tx.send(h.0 as isize).unwrap();
        let mut m = MSG::default();
        while GetMessageW(&mut m, None, 0, 0).as_bool() {
            DispatchMessageW(&m);
        }
    });
    let h = HWND(rx.recv().unwrap() as *mut _);
    assert!(send(h, "x"));
    unsafe { PostMessageW(Some(h), WM_CLOSE, WPARAM(0), LPARAM(0)).unwrap() };
    thread.join().unwrap();
}

#[test]
fn new_window_args_keep_secrets_off_the_command_line() {
    assert_eq!(new_window_args("C:\\a b"), ["--new-window", "C:\\a b"]);
    for none in [
        "",
        "ftp://bob:pw@h/x",
        "-x",
        "C:\\a\nselect=C:\\b",
        "https://h/x",
        "ms-settings:display",
        "other-link:x",
    ] {
        assert_eq!(new_window_args(none), ["--new-window"], "{none:?}");
    }
    assert_eq!(new_window_args("ftp://bob@h/x").len(), 2);
    let a = rexplorer_core::cli::parse(new_window_args("C:\\a b")).unwrap();
    assert!(a.new_window && a.paths == ["C:\\a b"]);
}

#[test]
fn a_tab_moves_only_onto_another_rexplorer_window() {
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW,
        DefWindowProcW,
        DestroyWindow,
        RegisterClassW,
        WINDOW_EX_STYLE,
        WNDCLASSW,
        WS_CHILD,
        WS_OVERLAPPEDWINDOW,
    };
    unsafe {
        unsafe extern "system" fn plain(
            h: HWND,
            m: u32,
            w: WPARAM,
            l: LPARAM,
        ) -> windows::Win32::Foundation::LRESULT {
            unsafe { DefWindowProcW(h, m, w, l) }
        }
        let hinst = windows::Win32::System::LibraryLoader::GetModuleHandleW(None).unwrap().into();
        let wc = WNDCLASSW {
            lpfnWndProc: Some(plain),
            hInstance: hinst,
            lpszClassName: w!("RexplorerMain"),
            ..Default::default()
        };
        RegisterClassW(&wc);
        let other = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("RexplorerMain"),
            PCWSTR::null(),
            WS_OVERLAPPEDWINDOW,
            0,
            0,
            100,
            100,
            None,
            None,
            Some(hinst),
            None,
        )
        .unwrap();
        let child = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("STATIC"),
            PCWSTR::null(),
            WS_CHILD,
            0,
            0,
            10,
            10,
            Some(other),
            None,
            None,
            None,
        )
        .unwrap();
        let stranger = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("STATIC"),
            PCWSTR::null(),
            WS_OVERLAPPEDWINDOW,
            0,
            0,
            10,
            10,
            None,
            None,
            None,
            None,
        )
        .unwrap();
        assert_eq!(
            other_main_window(child, stranger),
            Some(other),
            "a control of another window: that window"
        );
        assert_eq!(other_main_window(other, stranger), Some(other));
        assert_eq!(other_main_window(child, other), None, "our own window");
        assert_eq!(other_main_window(stranger, other), None, "not rexplorer");
        let _ = DestroyWindow(other);
        let _ = DestroyWindow(stranger);
    }
    // Versioned like a second launch's hand-off; the receiver reads it as one new tab.
    let p = tab_payload("C:\\a b");
    assert!(p.starts_with(&format!("v={}\n", rexplorer_core::cli::PROTOCOL)));
    let a = rexplorer_core::cli::parse_payload(&p).unwrap();
    assert!(a.new_tab && a.paths == ["C:\\a b"]);
}

#[test]
fn a_release_counts_only_inside_the_visible_frame_of_a_shown_window() {
    use windows::Win32::Foundation::RECT;
    let frame = RECT {
        left: 100,
        top: 50,
        right: 900,
        bottom: 650,
    };
    assert!(lands_on((100, 50), frame, true) && lands_on((899, 649), frame, true));
    // The invisible resize border WindowFromPoint still answers for: just outside the visible edge.
    for beside in [(95, 300), (904, 300), (500, 45), (500, 656), (900, 300), (500, 650)] {
        assert!(!lands_on(beside, frame, true), "{beside:?}");
    }
    assert!(
        !lands_on((500, 300), frame, false),
        "a minimized, hidden or cloaked window takes nothing"
    );
}

#[test]
fn release_lands_on_a_real_window_only_when_shown() {
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW,
        DestroyWindow,
        SW_SHOWNOACTIVATE,
        ShowWindow,
        WINDOW_EX_STYLE,
        WS_OVERLAPPEDWINDOW,
    };
    unsafe {
        let w = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("STATIC"),
            PCWSTR::null(),
            WS_OVERLAPPEDWINDOW,
            200,
            200,
            300,
            300,
            None,
            None,
            None,
            None,
        )
        .unwrap();
        assert!(!release_lands_on(w, (350, 350)), "hidden");
        let _ = ShowWindow(w, SW_SHOWNOACTIVATE);
        let shown = release_lands_on(w, (350, 350));
        let _ = DestroyWindow(w);
        assert!(shown);
    }
}

#[test]
fn find_main_window_no_panic() {
    let _ = find_main_window();
}

#[test]
fn restart_command_brings_back_the_window() {
    assert_eq!(
        restart_command(false, &[r"C:\x", "y"]),
        "--restart",
        "the main window's tabs are in the session file"
    );
    assert_eq!(
        restart_command(true, &[r"C:\", r"C:\a b", "ftp://bob:pw@h/", ""]),
        r#"--new-window "C:\\" "C:\a b""#,
        "no password, a root's quote kept"
    );
    let v: Vec<u16> = format!("x {}\0", restart_command(true, &[r"C:\", r"D:\a b\"]))
        .encode_utf16()
        .collect();
    let mut n = 0;
    let argv = unsafe {
        windows::Win32::UI::Shell::CommandLineToArgvW(windows::core::PCWSTR(v.as_ptr()), &mut n)
    };
    let got: Vec<String> = (1..n as usize)
        .map(|i| unsafe { (*argv.add(i)).to_string().unwrap() })
        .collect();
    unsafe {
        windows::Win32::Foundation::LocalFree(Some(windows::Win32::Foundation::HLOCAL(argv as _)))
    };
    assert_eq!(got, ["--new-window", r"C:\", r"D:\a b\"]);
    let long = "C:\\".to_string() + &"a".repeat(200);
    assert!(
        restart_command(true, &[long.as_str(); 10]).len() < 1024,
        "Windows' limit"
    );
}

#[test]
fn the_restart_registration_reads_back() {
    use windows::Win32::System::Recovery::GetApplicationRestartSettings;
    use windows::Win32::System::Threading::GetCurrentProcess;
    let line = restart_command(true, &[r"C:\Windows"]);
    unsafe {
        windows::Win32::System::Recovery::RegisterApplicationRestart(
            &windows::core::HSTRING::from(line.as_str()),
            RESTART_FLAGS,
        )
    }
    .unwrap();
    let (mut buf, mut len, mut flags) = ([0u16; 1024], 1024u32, 0u32);
    unsafe {
        GetApplicationRestartSettings(
            GetCurrentProcess(),
            Some(windows::core::PWSTR(buf.as_mut_ptr())),
            &mut len,
            Some(&mut flags),
        )
    }
    .unwrap();
    let _ = unsafe { windows::Win32::System::Recovery::UnregisterApplicationRestart() };
    assert_eq!(
        String::from_utf16_lossy(&buf[..len as usize]).trim_end_matches('\0'),
        line
    );
    assert_eq!(
        flags, 3,
        "RESTART_NO_CRASH | RESTART_NO_HANG: an update or a patch only"
    );
}

use rexplorer_core::com::ComInit;
use windows::Win32::UI::Shell::SHParseDisplayName;

use super::*;

#[test]
fn details_values_start_past_the_widest_label() {
    assert_eq!(label_split(0, 500, 60, 8), 200, "short labels: 2/5");
    assert_eq!(label_split(0, 500, 230, 8), 238);
    assert_eq!(label_split(0, 500, 400, 8), 300, "at most 3/5");
    assert_eq!(label_split(100, 600, 230, 8), 338);
}

// Exercise the WM_SIZE path the live layout uses, not a second relayout call.
fn set_rect(hwnd: HWND, rect: RECT) {
    unsafe {
        MoveWindow(
            hwnd,
            rect.left,
            rect.top,
            rect.right - rect.left,
            rect.bottom - rect.top,
            true,
        )
        .unwrap();
    }
}

fn pump() {
    let mut m = MSG::default();
    unsafe {
        while PeekMessageW(&mut m, None, 0, 0, PM_REMOVE).as_bool() {
            let _ = TranslateMessage(&m);
            DispatchMessageW(&m);
        }
    }
}

fn edit_text(hwnd: HWND) -> String {
    unsafe {
        let e = GetWindow(hwnd, GW_CHILD).unwrap();
        let n = GetWindowTextLengthW(e) as usize;
        let mut b = vec![0u16; n + 1];
        let got = GetWindowTextW(e, &mut b) as usize;
        String::from_utf16_lossy(&b[..got])
    }
}

#[test]
fn accessible_pane_and_name_changes() {
    use windows::Win32::UI::Accessibility::*;

    use crate::acc_test::*;
    let _com = ComInit::sta();
    unsafe {
        let parent = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("STATIC"),
            PCWSTR::null(),
            WS_POPUP,
            0,
            0,
            800,
            600,
            None,
            None,
            None,
            None,
        )
        .unwrap();
        let pane = create(parent, 7).unwrap();
        set_rect(
            pane,
            RECT {
                left: 0,
                top: 0,
                right: 400,
                bottom: 500,
            },
        );
        let acc = object(pane);
        assert_eq!(root(&acc).name, "Preview", "never an empty name");
        assert_eq!(root(&acc).role, ROLE_SYSTEM_PANE);
        assert_eq!(acc.accChildCount().unwrap(), 0);
        let hk = hook();
        // Caption mode: the file name and its detail line.
        (*state(pane)).name = "a.txt".into();
        (*state(pane)).detail = "Text, 1 KB".into();
        announce(pane, state(pane));
        let ev = hk.take();
        assert!(
            ev.contains(&(EVENT_OBJECT_NAMECHANGE, pane, 0))
                && ev.contains(&(EVENT_OBJECT_NAMECHANGE, pane, 1))
                && ev.contains(&(EVENT_OBJECT_NAMECHANGE, pane, 2)),
            "{ev:?}"
        );
        assert_eq!(root(&acc).name, "a.txt");
        let k = kids(&acc);
        assert_eq!(
            [k[0].name.as_str(), k[1].name.as_str()],
            ["a.txt", "Text, 1 KB"]
        );
        assert!(
            k.iter()
                .all(|k| k.role == ROLE_SYSTEM_STATICTEXT && k.state & STATE_SYSTEM_READONLY != 0)
        );
        announce(pane, state(pane));
        assert!(hk.take().is_empty(), "nothing changed, nothing raised");
        // Details mode: heading, sub line, rows.
        show_details(
            pane,
            None,
            DetailsText {
                heading: "3 items selected".into(),
                sub: String::new(),
                rows: vec![("Size", "5 KB".into())],
            },
            false,
        );
        assert!(hk.take().contains(&(EVENT_OBJECT_NAMECHANGE, pane, 0)));
        assert_eq!(
            kids(&acc).iter().map(|k| k.name.clone()).collect::<Vec<_>>(),
            ["3 items selected", "Size: 5 KB"]
        );
        show(pane, None);
        assert!(hk.take().contains(&(EVENT_OBJECT_NAMECHANGE, pane, 0)));
        assert_eq!(root(&acc).name, "Preview");
        // Alt+P: a live region change on the pane, whose name says it for a few seconds, hidden or shown.
        let _live = hook_range(
            EVENT_OBJECT_LIVEREGIONCHANGED,
            EVENT_OBJECT_LIVEREGIONCHANGED,
        );
        for (shown, text) in [(false, "Preview pane hidden"), (true, "Preview pane shown")] {
            let _ = ShowWindow(pane, if shown { SW_SHOW } else { SW_HIDE });
            note(pane, text);
            assert!(hk.take().contains(&(EVENT_OBJECT_LIVEREGIONCHANGED, pane, 0)));
            assert_eq!(root(&acc).name, text);
        }
        SendMessageW(pane, WM_TIMER, Some(WPARAM(NOTE_TIMER)), None);
        assert_eq!(root(&acc).name, "Preview", "back to the pane's own name");
        drop(hk);
        let _ = DestroyWindow(parent);
        pump();
    }
}

#[test]
fn pure_helpers() {
    assert_eq!(format_size(512), "512 B");
    assert_eq!(format_size(1536 * 1024), "1.5 MB");
    assert_eq!(decode_text(b"\xef\xbb\xbfa\nb\r\nc\rd"), "a\r\nb\r\nc\r\nd");
    assert_eq!(thumb_size(300, 200, 44), 156);
    assert_eq!(thumb_size(100, 10, 44), 1);
    assert_eq!(detail_text(None, "Folder"), "Folder");
}

#[test]
fn details_pure_helpers() {
    assert_eq!(
        strip_marks("\u{200e}1/2/2026\u{200f} \u{202a}3:04\u{202c}"),
        "1/2/2026 3:04"
    );
    assert!(dims_allowed(0x20));
    assert!(!dims_allowed(0x0040_0000));
    assert!(!dims_allowed(0x1000));
    assert!(!dims_allowed(0x0040_0020));
    assert_eq!(details_edge(300, 800, 256), 256);
    assert_eq!(details_edge(200, 800, 256), 200);
    assert_eq!(details_edge(300, 300, 256), 150);
    assert_eq!(details_edge(0, 0, 256), 1);
}

#[test]
fn details_mode_rows_picture_and_dimensions() {
    let _com = ComInit::sta();
    let dir = std::env::temp_dir().join(format!("rexplorer-details-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let bmp = dir.join("p.bmp");
    let mut b = b"BM".to_vec();
    for v in [54u32 + 24, 0, 54, 40, 2, 3] {
        b.extend_from_slice(&v.to_le_bytes());
    }
    b.extend_from_slice(&1u16.to_le_bytes());
    b.extend_from_slice(&24u16.to_le_bytes());
    b.extend_from_slice(&[0u8; 24]);
    b.extend_from_slice(&[0x80u8; 24]);
    std::fs::write(&bmp, &b).unwrap();
    let digits = |s: &str| s.chars().filter(char::is_ascii_digit).collect::<String>();
    assert_eq!(digits(&image_dimensions(&bmp).expect("dimensions")), "23");
    let mut pi = std::ptr::null_mut();
    let abs = unsafe {
        SHParseDisplayName(&HSTRING::from(bmp.as_os_str()), None, &mut pi, 0, None).unwrap();
        Pidl::from_raw(pi)
    };
    let text = |h: &str| DetailsText {
        heading: h.into(),
        sub: String::new(),
        rows: vec![],
    };
    unsafe {
        let parent = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("STATIC"),
            PCWSTR::null(),
            WS_OVERLAPPEDWINDOW,
            0,
            0,
            800,
            600,
            None,
            None,
            None,
            None,
        )
        .unwrap();
        let pane = create(parent, 7).unwrap();
        set_rect(
            pane,
            RECT {
                left: 0,
                top: 0,
                right: 400,
                bottom: 500,
            },
        );
        pump();

        show_details(pane, None, text("3 items selected"), false);
        assert_eq!(
            details_of(pane).map(|d| d.0).as_deref(),
            Some("3 items selected")
        );
        assert!(!has_bitmap(pane));

        let subject = Subject {
            path: Some(bmp.clone()),
            abs_pidl: abs,
            name: "p.bmp".into(),
            is_folder: false,
            size: Some(78),
            type_text: "BMP".into(),
        };
        show_details(pane, Some(subject), text("p.bmp"), true);
        let mut dims = None;
        for _ in 0..300 {
            pump();
            dims = details_of(pane).and_then(|d| d.1.into_iter().find(|r| r.0 == "Dimensions"));
            if dims.is_some() && has_bitmap(pane) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(has_bitmap(pane), "the picture comes through the cache");
        assert_eq!(digits(&dims.expect("a Dimensions row").1), "23");

        show(pane, None);
        assert!(details_of(pane).is_none());
        assert!(!has_bitmap(pane));
        let _ = DestroyWindow(parent);
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn show_text_folder_and_clear() {
    let _com = ComInit::sta();
    let dir = std::env::temp_dir().join(format!("rexplorer-preview_pane-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("a.txt");
    std::fs::write(&file, "hola\nmundo").unwrap();
    let parse = |p: &std::path::Path| {
        let mut pi = std::ptr::null_mut();
        unsafe {
            SHParseDisplayName(&HSTRING::from(p.as_os_str()), None, &mut pi, 0, None).unwrap();
            Pidl::from_raw(pi)
        }
    };
    unsafe {
        let parent = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("STATIC"),
            PCWSTR::null(),
            WS_OVERLAPPEDWINDOW,
            0,
            0,
            800,
            600,
            None,
            None,
            None,
            None,
        )
        .unwrap();
        let pane = create(parent, 7).unwrap();
        set_rect(
            pane,
            RECT {
                left: 0,
                top: 0,
                right: 400,
                bottom: 500,
            },
        );
        pump();

        show(
            pane,
            Some(Subject {
                path: Some(file.clone()),
                abs_pidl: parse(&file),
                name: "a.txt".into(),
                is_folder: false,
                size: Some(10),
                type_text: "Text".into(),
            }),
        );
        // The text arrives from a worker through PV_READY.
        for _ in 0..200 {
            pump();
            if !edit_text(pane).is_empty() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert_eq!(edit_text(pane), "hola\r\nmundo");

        // The same file version again leaves the Edit's text alone.
        let _ = SetWindowTextW(GetWindow(pane, GW_CHILD).unwrap(), w!("kept"));
        show(
            pane,
            Some(Subject {
                path: Some(file.clone()),
                abs_pidl: parse(&file),
                name: "a.txt".into(),
                is_folder: false,
                size: Some(10),
                type_text: "Text".into(),
            }),
        );
        pump();
        assert_eq!(edit_text(pane), "kept");

        show(
            pane,
            Some(Subject {
                path: Some(dir.clone()),
                abs_pidl: parse(&dir),
                name: "d".into(),
                is_folder: true,
                size: None,
                type_text: "Folder".into(),
            }),
        );
        pump();
        assert!(has_bitmap(pane));
        assert_eq!(edit_text(pane), "");

        show(pane, None);
        assert!(!has_bitmap(pane));
        let _ = DestroyWindow(parent);
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn preview_pixel_accounting_releases_only_last_owner() {
    static TEST_BYTES: AtomicU64 = AtomicU64::new(0);
    let token = Arc::new(Reservation::acquire(&TEST_BYTES, 16, 12).unwrap());
    let displayed = token.clone();
    drop(token);
    assert!(Reservation::acquire(&TEST_BYTES, 16, 5).is_none());
    assert_eq!(TEST_BYTES.load(Ordering::Acquire), 12);
    drop(displayed);
    assert_eq!(TEST_BYTES.load(Ordering::Acquire), 0);
    assert!(Reservation::acquire(&TEST_BYTES, 16, 16).is_some());
    assert_eq!(TEST_BYTES.load(Ordering::Acquire), 0);

    let bm = BITMAP {
        bmWidth: 5,
        bmHeight: 3,
        bmWidthBytes: 32,
        ..Default::default()
    };
    assert_eq!(bitmap_bytes(&bm), Some(96), "actual padded stride");
    assert_eq!(
        bitmap_bytes(&BITMAP {
            bmHeight: i32::MIN,
            ..bm
        }),
        None
    );
}

#[test]
fn preview_queue_coalesces_and_retires_hover_before_selection() {
    let mut q = Queue::default();
    let request = |path: &str, notify| Request {
        work: Work::Dimensions(PathBuf::from(path)),
        notify,
        wanted: Arc::new(AtomicBool::new(true)),
    };
    q.push(request("hover1", 0));
    let first = q.take().unwrap();
    q.push(request("hover2", 0));
    assert!(!first.wanted.load(Ordering::Acquire));
    q.push(request("dims1", 1));
    q.push(request("dims2", 1));
    assert!(q.hover.is_none());
    let next = q.take().unwrap();
    assert!(matches!(next.work, Work::Dimensions(p) if p == std::path::Path::new("dims2")));
    assert!(q.take().is_none());
}

use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW,
    DestroyWindow,
    DispatchMessageW,
    MSG,
    PM_REMOVE,
    PeekMessageW,
    WINDOW_EX_STYLE,
    WS_OVERLAPPEDWINDOW,
};

use super::*;
use crate::com::ComInit;

#[test]
fn kind_classifies() {
    assert_eq!(kind("rs"), Kind::Text);
    assert_eq!(kind(".CSV"), Kind::Text);
    assert_eq!(kind("png"), Kind::Image);
    assert_eq!(kind("zzz-not-a-type"), Kind::None);
}

#[test]
fn only_light_types_prefetch() {
    for e in ["pdf", "docx", "heic", "mp4", "tif", "zzz-not-a-type"] {
        assert!(!prefetchable(e), "{e}");
    }
    for e in ["txt", "JPG", ".png", "rs"] {
        assert!(prefetchable(e), "{e}");
    }
    assert!(is_image("HEIC") && is_image(".png") && !is_image("pdf") && !is_image("txt"));
}

#[test]
fn txt_has_a_system_preview_handler() {
    let _com = ComInit::sta();
    assert!(handler_clsid("txt").is_some());
}

#[test]
fn internet_zone_files_get_no_handler() {
    let dir = std::env::temp_dir().join(format!("rexplorer-preview-motw-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let (local, downloaded) = (dir.join("l.txt"), dir.join("d.txt"));
    std::fs::write(&local, "x").unwrap();
    std::fs::write(&downloaded, "x").unwrap();
    std::fs::write(
        format!("{}:Zone.Identifier", downloaded.display()),
        "[ZoneTransfer]\r\nZoneId=3\r\n",
    )
    .unwrap();
    let (l, d) = (internet_zone(&local), internet_zone(&downloaded));
    let err = open(&downloaded, HWND::default(), RECT::default()).err().map(|e| e.message());
    let _ = std::fs::remove_dir_all(&dir);
    assert!(!l && d);
    assert!(
        err.as_deref().is_some_and(|m| m.contains("internet zone")),
        "{err:?}"
    );
}

#[test]
fn a_file_on_an_internet_zone_share_gets_no_handler_whatever_the_server_says() {
    let _com = ComInit::sta();
    // A share reached by a public address (TEST-NET-3): asked by name only, nothing connects.
    assert!(internet_zone(Path::new(r"\\203.0.113.7\s\a.docx")));
    assert!(!internet_zone(Path::new(r"C:\Windows\win.ini")));
}

#[test]
fn open_txt_preview_in_hidden_window() {
    let _com = ComInit::sta();
    let dir = std::env::temp_dir().join(format!("rexplorer-preview-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("a.txt");
    std::fs::write(&file, "hello preview").unwrap();
    let rect = RECT {
        left: 0,
        top: 0,
        right: 400,
        bottom: 300,
    };
    unsafe {
        let host = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("STATIC"),
            w!("host"),
            WS_OVERLAPPEDWINDOW,
            0,
            0,
            400,
            300,
            None,
            None,
            None,
            None,
        )
        .unwrap();
        match open(&file, host, rect) {
            Ok(p) => {
                let mut msg = MSG::default();
                for _ in 0..50 {
                    while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                        DispatchMessageW(&msg);
                    }
                }
                drop(p);
            }
            // prevhost surrogate can be unavailable in non-interactive sessions.
            Err(e) if e.code().0 as u32 == 0x80080005 || e.code().0 as u32 == 0x80040154 => {
                eprintln!("preview unavailable in this session: {e}");
            }
            Err(e) => {
                let _ = DestroyWindow(host);
                let _ = std::fs::remove_dir_all(&dir);
                panic!("open failed: {e}");
            }
        }
        let _ = DestroyWindow(host);
    }
    let _ = std::fs::remove_dir_all(&dir);
}

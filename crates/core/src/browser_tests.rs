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
use windows::core::w;

use super::*;
use crate::com::ComInit;
use crate::folder::ShellFolder;

#[test]
fn browser_creates_and_browses() {
    // The browser's items view is the shell's DirectUI (DUI70.dll): one at a time with the other shell-UI tests (#94).
    let _l = crate::com::SHELL_UI.lock();
    let _c = ComInit::sta();
    let parent = unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("STATIC"),
            w!("host"),
            WS_OVERLAPPEDWINDOW,
            0,
            0,
            600,
            400,
            None,
            None,
            None,
            None,
        )
    }
    .unwrap();
    let rect = RECT {
        left: 0,
        top: 0,
        right: 600,
        bottom: 400,
    };
    {
        let b = create(parent, rect, Box::new(|_| {})).unwrap();
        b.browse(&ShellFolder::parse(r"C:\Windows").unwrap().pidl).unwrap();
        for _ in 0..50 {
            let mut msg = MSG::default();
            while unsafe { PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE) }.as_bool() {
                unsafe { DispatchMessageW(&msg) };
            }
            // Time for the view's background enumeration to report before the window is destroyed.
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(!b.hwnd().is_invalid());
        b.set_rect(RECT {
            left: 0,
            top: 0,
            right: 300,
            bottom: 200,
        })
        .unwrap();
    }
    unsafe { DestroyWindow(parent).unwrap() };
}

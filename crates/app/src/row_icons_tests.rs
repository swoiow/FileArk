use std::time::{Duration, Instant};

use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW,
    DestroyWindow,
    PM_REMOVE,
    WINDOW_EX_STYLE,
    WS_OVERLAPPEDWINDOW,
};
use windows::core::{PCWSTR, w};

use super::*;

/// The next icon found for `h`, waiting up to 10 s.
fn found(h: HWND) -> Option<Found> {
    let start = Instant::now();
    let mut m = MSG::default();
    while start.elapsed() < Duration::from_secs(10) {
        while unsafe { PeekMessageW(&mut m, Some(h), WM_ROW_ICON, WM_ROW_ICON, PM_REMOVE) }
            .as_bool()
        {
            if let Some(f) = FOUND.take(h) {
                return Some(f);
            }
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    None
}

#[test]
fn a_row_shows_its_placeholder_until_the_worker_posts_its_icon() {
    let _com = ComInit::sta();
    let dir = std::env::temp_dir().join(format!("rexplorer-row-icons-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("a.txt"), "x").unwrap();
    let folder = ShellFolder::parse(&dir.display().to_string()).unwrap();
    let item = folder.enumerate().unwrap().remove(0);
    unsafe {
        let (ex, class, style) = (WINDOW_EX_STYLE(0), w!("STATIC"), WS_OVERLAPPEDWINDOW);
        let h = CreateWindowExW(
            ex,
            class,
            PCWSTR::null(),
            style,
            0,
            0,
            10,
            10,
            None,
            None,
            None,
            None,
        );
        let h = h.unwrap();
        let mut icons = RowIcons::start(h);
        let id = item.pidl.as_ptr() as usize;
        let shown = icons.ask(3, id, &item, &folder.pidl);
        assert_eq!(
            icons.ask(3, id, &item, &folder.pidl),
            shown,
            "asked once: the placeholder again"
        );
        let f = found(h).expect("the worker posts the icon");
        assert_eq!(
            (f.row, f.icon),
            (3, crate::source::shell_icon(&item, &folder.pidl))
        );
        assert!(crate::source::same_pidl(&f.child, &item.pidl));
        assert!(crate::source::same_pidl(&f.folder, &folder.pidl));
        assert_eq!(icons.answered(3), Some(shown));
        // Replaced rows: nothing asked for the old ones stays asked or queued.
        icons.ask(4, id, &item, &folder.pidl);
        icons.reset();
        assert!(icons.asked.is_empty() && icons.queue.lock().unwrap().is_empty());
        drop(icons);
        let _ = DestroyWindow(h);
    }
    let _ = std::fs::remove_dir_all(&dir);
}

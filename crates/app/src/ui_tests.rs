use windows::Win32::UI::WindowsAndMessaging::{SC_CLOSE, SC_KEYMENU};

use super::check_pixel;

#[test]
fn check_pixels_are_antialiased() {
    let corner = check_pixel(2, 2, 16, true, 0x245B9C, 0x526075);
    assert!(
        corner >> 24 > 0 && corner >> 24 < 255,
        "corner blends: {corner:#x}"
    );
    assert_eq!(check_pixel(8, 8, 16, true, 0x245B9C, 0x526075) >> 24, 255);
    assert_eq!(check_pixel(8, 8, 16, false, 0x245B9C, 0x526075), 0);
    assert!(check_pixel(2, 8, 16, false, 0x245B9C, 0x526075) >> 24 > 0);
}

use super::{crumb_folders, is_bare_menu_key, is_fs_path, next_pane, panes_in_order};

thread_local! {
    /// The menu `track_owner` looks at, and whether its first entry was lit when the menu's loop went idle.
    static TRACKED: std::cell::Cell<(isize, Option<bool>)> = const { std::cell::Cell::new((0, None)) };
}

unsafe extern "system" fn track_owner(
    hwnd: windows::Win32::Foundation::HWND,
    msg: u32,
    wparam: windows::Win32::Foundation::WPARAM,
    lparam: windows::Win32::Foundation::LPARAM,
) -> windows::Win32::Foundation::LRESULT {
    use windows::Win32::UI::WindowsAndMessaging::*;
    // Idle: every queued message, the posted Down too, was read. The timer only ends a menu that never idles.
    if msg == WM_ENTERIDLE || msg == WM_TIMER {
        let (m, _) = TRACKED.get();
        if msg == WM_ENTERIDLE {
            TRACKED.set((
                m,
                Some(GetMenuState(HMENU(m as *mut _), 0, MF_BYPOSITION) & MF_HILITE.0 != 0),
            ));
        }
        let _ = EndMenu();
        return windows::Win32::Foundation::LRESULT(0);
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

#[test]
fn a_menu_opened_by_a_key_selects_its_first_entry() {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::Input::KeyboardAndMouse::VK_DOWN;
    use windows::Win32::UI::WindowsAndMessaging::*;
    use windows::core::{PCWSTR, w};
    unsafe {
        let hinst = GetModuleHandleW(None).unwrap().into();
        let wc = WNDCLASSW {
            lpfnWndProc: Some(track_owner),
            hInstance: hinst,
            lpszClassName: w!("RexTrackTestOwner"),
            ..Default::default()
        };
        RegisterClassW(&wc);
        let owner: HWND = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("RexTrackTestOwner"),
            PCWSTR::null(),
            WS_OVERLAPPEDWINDOW,
            0,
            0,
            200,
            200,
            None,
            None,
            Some(hinst),
            None,
        )
        .unwrap();
        for key in [false, true] {
            let menu = CreatePopupMenu().unwrap();
            let _ = AppendMenuW(menu, MF_STRING, 1, w!("first"));
            let _ = AppendMenuW(menu, MF_STRING, 2, w!("second"));
            TRACKED.set((menu.0 as isize, None));
            SetTimer(Some(owner), 9, 5000, None);
            let mut picked = usize::MAX;
            if key {
                crate::toolbar::by_key(|| picked = super::track(menu, owner, 0, 0));
            } else {
                picked = super::track(menu, owner, 0, 0);
            }
            let _ = KillTimer(Some(owner), 9);
            let _ = DestroyMenu(menu);
            assert_eq!(picked, 0);
            assert_eq!(
                TRACKED.get().1,
                Some(key),
                "opened by a key: the first entry lit; by the mouse: none"
            );
        }
        // No entries, no menu: the Down posted for it must not stay queued for the window (the list would move).
        let empty = CreatePopupMenu().unwrap();
        crate::toolbar::by_key(|| {
            super::track(empty, owner, 0, 0);
        });
        let _ = DestroyMenu(empty);
        let mut m = MSG::default();
        let left = PeekMessageW(&mut m, Some(owner), WM_KEYDOWN, WM_KEYDOWN, PM_REMOVE).as_bool();
        assert!(
            !left || m.wParam.0 != VK_DOWN.0 as usize,
            "a Down was left for the window"
        );
        DestroyWindow(owner).unwrap();
    }
}

#[test]
fn a_crumbs_drop_down_shows_the_folders_the_list_shows() {
    use windows::Win32::Storage::FileSystem::{
        FILE_ATTRIBUTE_HIDDEN,
        FILE_ATTRIBUTE_SYSTEM,
        SetFileAttributesW,
    };
    let _com = rexplorer_core::com::ComInit::mta();
    let dir = std::env::temp_dir().join(format!("rexplorer-crumb-folders-{}", std::process::id()));
    for d in ["plain", "hidden", "protected"] {
        std::fs::create_dir_all(dir.join(d)).unwrap();
    }
    let set = |d: &str, a| {
        unsafe { SetFileAttributesW(&windows::core::HSTRING::from(dir.join(d).as_os_str()), a) }
            .unwrap()
    };
    set("hidden", FILE_ATTRIBUTE_HIDDEN);
    set("protected", FILE_ATTRIBUTE_HIDDEN | FILE_ATTRIBUTE_SYSTEM);
    let folder = rexplorer_core::ShellFolder::parse(&dir.display().to_string()).unwrap();
    let names = |show| {
        crumb_folders(&folder, show)
            .unwrap()
            .iter()
            .map(|i| i.file_name())
            .collect::<Vec<_>>()
    };
    let got = [names((false, false)), names((true, false)), names((true, true))];
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(got[0], ["plain"]);
    assert_eq!(got[1], ["hidden", "plain"]);
    assert_eq!(got[2], ["hidden", "plain", "protected"]);
}

#[test]
fn alt_or_f10_alone_is_the_menu_key() {
    let k = SC_KEYMENU as usize;
    assert!(is_bare_menu_key(k, 0, false));
    assert!(
        is_bare_menu_key(k | 3, 0, false),
        "the low four bits are the system's own"
    );
    assert!(
        !is_bare_menu_key(k, ' ' as isize, false),
        "Alt+Space: the window menu"
    );
    assert!(!is_bare_menu_key(k, 'f' as isize, false), "Alt+letter");
    assert!(!is_bare_menu_key(k, 0, true), "Shift+F10: the context menu");
    assert!(!is_bare_menu_key(SC_CLOSE as usize, 0, false));
}

#[test]
fn fs_paths() {
    assert!(is_fs_path("C:\\Users"));
    assert!(is_fs_path("d:"));
    assert!(is_fs_path("\\\\server\\share"));
    assert!(!is_fs_path("::{20D04FE0-3AEA-1069-A2D8-08002B30309D}"));
    assert!(!is_fs_path("shell:Desktop"));
    assert!(!is_fs_path("C"));
}

#[test]
fn f6_cycles_panes() {
    assert_eq!(next_pane(Some(0), 4, false), 1);
    assert_eq!(next_pane(Some(3), 4, false), 0);
    assert_eq!(next_pane(Some(0), 4, true), 3);
    assert_eq!(next_pane(Some(2), 3, true), 1);
    assert_eq!(
        (next_pane(None, 3, false), next_pane(None, 3, true)),
        (0, 0)
    );
    let bars = [Some("nav"), Some("tools"), Some("cmds")];
    let order = panes_in_order(
        "view",
        None,
        Some("crumbs"),
        "addr",
        "search",
        [Some("side"), Some("tree")],
        Some("strip"),
        bars,
    );
    assert_eq!(
        order,
        [
            "view", "crumbs", "addr", "search", "side", "tree", "strip", "nav", "tools", "cmds"
        ]
    );
    let walked: Vec<_> =
        std::iter::successors(Some(0), |&i| Some(next_pane(Some(i), order.len(), false)))
            .take(11)
            .map(|i| order[i])
            .collect();
    assert_eq!(
        walked,
        [
            "view", "crumbs", "addr", "search", "side", "tree", "strip", "nav", "tools", "cmds",
            "view"
        ]
    );
    assert_eq!(
        panes_in_order(
            "view",
            None,
            None,
            "addr",
            "search",
            [None, None],
            None,
            [None, Some("tools"), None]
        ),
        ["view", "addr", "search", "tools"],
        "hidden panes are skipped"
    );
    assert_eq!(
        panes_in_order(
            "view",
            None,
            None,
            "addr",
            "search",
            [None, Some("tree")],
            None,
            [None; 3]
        ),
        ["view", "addr", "search", "tree"]
    );
}

#[test]
fn f6_cycles_two_lists() {
    // Dual pane: the first pane's list, then the second's, then the breadcrumb, whichever pane has the focus.
    let order = panes_in_order(
        "first",
        Some("second"),
        Some("crumbs"),
        "addr",
        "search",
        [None, None],
        None,
        [None; 3],
    );
    assert_eq!(order, ["first", "second", "crumbs", "addr", "search"]);
    let walked: Vec<_> =
        std::iter::successors(Some(0), |&i| Some(next_pane(Some(i), order.len(), false)))
            .take(6)
            .map(|i| order[i])
            .collect();
    assert_eq!(
        walked,
        ["first", "second", "crumbs", "addr", "search", "first"]
    );
    assert_eq!(
        order[next_pane(Some(1), order.len(), true)],
        "first",
        "Shift+F6 from the second list goes back to the first"
    );
}

#[test]
fn title_subtitle_is_the_folder_file_split() {
    // The design content head, not the status bar's "N items" repeated.
    assert_eq!(super::title_stats(1, 0), "1 folder \u{b7} 0 files");
    assert_eq!(super::title_stats(3, 12), "3 folders \u{b7} 12 files");
}

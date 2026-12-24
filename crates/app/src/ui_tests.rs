use windows::Win32::UI::WindowsAndMessaging::{SC_CLOSE, SC_KEYMENU};

use super::state_pixel;

#[test]
fn file_list_style_never_enables_independent_native_checkbox_toggle() {
    let mut profile = fm_core::settings::Profile::default_profile();
    for enabled in [false, true] {
        profile.item_checkboxes = enabled;
        assert_eq!(
            super::list_ex(&profile) & windows::Win32::UI::Controls::LVS_EX_CHECKBOXES,
            0
        );
    }
}

#[test]
fn selection_check_is_blank_until_selected_but_options_keep_their_boxes() {
    for g in [16, 20, 24, 32, 48] {
        let pixel = |x, y, on, selection_only| {
            state_pixel(x, y, g, on, selection_only, [0x245B9C, 0x526075, 0xFF_FFFF])
        };
        assert!((0..g).all(|y| (0..g).all(|x| pixel(x, y, false, true) == 0)));
        assert_eq!(pixel(0, 0, true, true), 0);
        assert_eq!(pixel(g / 2, g / 2, true, true) >> 24, 255);
        // The 16 DIP slot contains a centered 12 DIP glyph (not the old 8 DIP).
        let coverage: u32 = (0..g).map(|x| pixel(x, g / 2, true, true) >> 24).sum();
        assert!(
            (coverage as f32 / 255.0 - g as f32 * 0.75).abs() < 0.05,
            "glyph width at {g}px"
        );
        assert!(
            (0..g).any(|y| (0..g).any(|x| {
                let alpha = pixel(x, y, true, true) >> 24;
                alpha > 0 && alpha < 255
            })),
            "DPI-independent antialiasing at {g}px"
        );
        // At the actual tick edge an opaque pixel must be a mixture of
        // accent and ink, not thresholded to either endpoint. Verify the
        // premultiplied invariant on all pixels as well.
        assert!(
            (0..g).any(|y| (0..g).any(|x| {
                let p = pixel(x, y, true, true);
                p >> 24 == 255 && (0x245B9C < (p & 0xFF_FFFF)) && (p & 0xFF_FFFF) < 0xFF_FFFF
            })),
            "mixed tick edge at {g}px"
        );
        for y in 0..g {
            for x in 0..g {
                let p = pixel(x, y, true, true);
                assert!([p >> 16 & 255, p >> 8 & 255, p & 255].iter().all(|c| *c <= p >> 24));
            }
        }
        assert!((0..g).any(|x| pixel(x, g / 2, false, false) >> 24 > 0));
    }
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
            lpszClassName: w!("FileboxTrackTestOwner"),
            ..Default::default()
        };
        RegisterClassW(&wc);
        let owner: HWND = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("FileboxTrackTestOwner"),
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
    let _com = fm_core::com::ComInit::mta();
    let dir = std::env::temp_dir().join(format!("filebox-crumb-folders-{}", std::process::id()));
    for d in ["plain", "hidden", "protected"] {
        std::fs::create_dir_all(dir.join(d)).unwrap();
    }
    let set = |d: &str, a| {
        unsafe { SetFileAttributesW(&windows::core::HSTRING::from(dir.join(d).as_os_str()), a) }
            .unwrap()
    };
    set("hidden", FILE_ATTRIBUTE_HIDDEN);
    set("protected", FILE_ATTRIBUTE_HIDDEN | FILE_ATTRIBUTE_SYSTEM);
    let folder = fm_core::ShellFolder::parse(&dir.display().to_string()).unwrap();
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
        Some("inspector"),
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
            "view",
            "inspector",
            "crumbs",
            "addr",
            "search",
            "side",
            "tree",
            "strip",
            "nav",
            "tools",
            "cmds"
        ]
    );
    let walked: Vec<_> =
        std::iter::successors(Some(0), |&i| Some(next_pane(Some(i), order.len(), false)))
            .take(12)
            .map(|i| order[i])
            .collect();
    assert_eq!(
        walked,
        [
            "view",
            "inspector",
            "crumbs",
            "addr",
            "search",
            "side",
            "tree",
            "strip",
            "nav",
            "tools",
            "cmds",
            "view"
        ]
    );
    assert_eq!(
        panes_in_order(
            "view",
            None,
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
        None,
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

#[test]
fn file_state_images_are_owned_reused_and_detached() {
    use super::*;
    unsafe {
        let controls = INITCOMMONCONTROLSEX {
            dwSize: size_of::<INITCOMMONCONTROLSEX>() as u32,
            dwICC: ICC_LISTVIEW_CLASSES,
        };
        assert!(InitCommonControlsEx(&controls).as_bool());
        let host = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("STATIC"),
            PCWSTR::null(),
            WS_OVERLAPPEDWINDOW,
            0,
            0,
            260,
            220,
            None,
            None,
            None,
            None,
        )
        .unwrap();
        let list = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            WC_LISTVIEWW,
            PCWSTR::null(),
            WS_CHILD | WINDOW_STYLE(LVS_REPORT | LVS_OWNERDATA | LVS_SHAREIMAGELISTS),
            0,
            0,
            240,
            180,
            Some(host),
            None,
            None,
            None,
        )
        .unwrap();
        // No rows or small image list yet: hierarchy reserves the same
        // icon/gap/padding tokens, then adds the *attached* state slot in px.
        let chrome = || crate::list::hierarchy_name_chrome_px(list, 96, 4);
        let unchecked = chrome();
        assert_eq!(unchecked, 6 + 16 + 4 + 3);
        assert!(bind_file_checks(list, &Theme::light(), 96));
        let first = file_check_images(list).unwrap();
        assert_eq!(file_check_slot(list), 16);
        assert_eq!(chrome(), unchecked + 16);
        assert!(bind_file_checks(list, &Theme::light(), 96));
        assert_eq!(file_check_images(list), Some(first));
        assert!(bind_file_checks(list, &Theme::dark(), 144));
        assert_eq!(file_check_slot(list), 24);
        assert_eq!(chrome(), unchecked + 24);
        release_file_checks(list);
        assert_eq!(chrome(), unchecked);
        assert!(file_check_images(list).is_none());
        assert!(state_list(list).is_invalid());
        release_file_checks(list);
        DestroyWindow(host).unwrap();
    }
}

#[test]
fn filebox_menu_bitmap_minimum_does_not_change_native_command_or_check_state() {
    use std::ffi::c_void;

    use windows::Win32::Graphics::Gdi::{BITMAP, DeleteObject, GetObjectW};
    use windows::Win32::UI::WindowsAndMessaging::*;

    use super::{Entry, build_menu_with_geometry};
    unsafe {
        let entries = [
            Entry::new(1, "First", 0xE72C),
            Entry {
                checked: true,
                ..Entry::new(2, "Checked", 0)
            },
            Entry::sep(),
            Entry::submenu("Submenu", 0, &[(1, "Child".into())], &[1], 10),
            Entry::new(3, "Disabled", 0).enabled(false),
        ];
        let mut bitmaps = Vec::new();
        let g = crate::layout::menu_bitmap_geometry(
            120,
            20,
            crate::layout::MenuMetricPolicy::AppOwned(crate::layout::Density::Balanced),
        );
        let menu = build_menu_with_geometry(&entries, &mut bitmaps, g, 120, true, &mut None);
        assert_eq!(GetMenuItemCount(Some(menu)), 5);
        let info = |m, pos| {
            let mut i = MENUITEMINFOW {
                cbSize: size_of::<MENUITEMINFOW>() as u32,
                fMask: MIIM_BITMAP | MIIM_ID | MIIM_STATE | MIIM_FTYPE,
                ..Default::default()
            };
            GetMenuItemInfoW(m, pos, true, &mut i).unwrap();
            i
        };
        let first = info(menu, 0);
        let checked = info(menu, 1);
        let sep = info(menu, 2);
        let sub = info(menu, 3);
        let disabled = info(menu, 4);
        let child = info(GetSubMenu(menu, 3), 0);
        let own = fm_core::menu::OWN_FIRST;
        assert_eq!(first.wID, own + 1);
        assert_eq!(checked.wID, own + 2);
        assert_eq!(disabled.wID, own + 3);
        assert_eq!(child.wID, own + 11);
        assert!(checked.fState.contains(MFS_CHECKED));
        assert!(child.fState.contains(MFS_CHECKED));
        // InsertMenuW uses legacy MF_GRAYED (0x01), while MFS_GRAYED is
        // a composite 0x03 mask. Compare the real native state before and
        // after attaching the bitmap, rather than requiring both bits.
        let reference = CreatePopupMenu().unwrap();
        InsertMenuW(
            reference,
            0,
            MF_BYPOSITION | MF_STRING | MF_GRAYED,
            (own + 3) as usize,
            windows::core::w!("Disabled"),
        )
        .unwrap();
        let native_disabled = info(reference, 0).fState.0 & MFS_DISABLED.0;
        DestroyMenu(reference).unwrap();
        assert_ne!(native_disabled, 0, "native reference must be disabled");
        assert_eq!(disabled.fState.0 & MFS_DISABLED.0, native_disabled);
        assert_eq!(first.fState.0 & MFS_DISABLED.0, 0);
        assert!(sep.fType.contains(MFT_SEPARATOR));
        assert!(sep.hbmpItem.is_invalid());
        assert_ne!(first.hbmpItem, checked.hbmpItem);
        assert_eq!(checked.hbmpItem, sub.hbmpItem);
        assert_eq!(checked.hbmpItem, disabled.hbmpItem);
        assert_eq!(checked.hbmpItem, child.hbmpItem);
        assert_eq!(bitmaps.len(), 2);
        for b in &bitmaps {
            let mut bitmap = BITMAP::default();
            assert_ne!(
                GetObjectW(
                    (*b).into(),
                    size_of::<BITMAP>() as i32,
                    Some(&mut bitmap as *mut _ as *mut c_void)
                ),
                0
            );
            assert_eq!((bitmap.bmWidth, bitmap.bmHeight), (g.icon, g.height));
            let bytes = std::slice::from_raw_parts(
                bitmap.bmBits as *const u8,
                (g.icon * g.height * 4) as usize,
            );
            let pad = (g.top * g.icon * 4) as usize;
            assert!(bytes[..pad].iter().all(|&v| v == 0));
            assert!(bytes[pad + (g.icon * g.icon * 4) as usize..].iter().all(|&v| v == 0));
        }
        DestroyMenu(menu).unwrap();
        for b in bitmaps {
            let _ = DeleteObject(b.into());
        }
    }
}

#[test]
fn text_popup_uses_owned_request_without_changing_native_state_or_ids() {
    use windows::Win32::Graphics::Gdi::DeleteObject;
    use windows::Win32::UI::WindowsAndMessaging::*;

    use super::{HEADING, build_text_menu_with_geometry};
    use crate::layout::{Density, MenuMetricPolicy, menu_bitmap_geometry};

    unsafe {
        let entries = [
            (HEADING, "Heading".into()),
            (7, "Checked".into()),
            (0, String::new()),
            (8, "Plain".into()),
        ];
        let info = |menu, pos| {
            let mut i = MENUITEMINFOW {
                cbSize: size_of::<MENUITEMINFOW>() as u32,
                fMask: MIIM_BITMAP | MIIM_ID | MIIM_STATE | MIIM_FTYPE,
                ..Default::default()
            };
            GetMenuItemInfoW(menu, pos, true, &mut i).unwrap();
            i
        };
        let native = menu_bitmap_geometry(120, 20, MenuMetricPolicy::NativeShell);
        let mut native_bitmaps = Vec::new();
        let reference = build_text_menu_with_geometry(&entries, &[7], native, &mut native_bitmaps);
        assert!(native_bitmaps.is_empty());
        assert_eq!(GetMenuItemCount(Some(reference)), 4);
        assert_ne!(info(reference, 0).fState.0 & MFS_DISABLED.0, 0);
        assert_eq!(info(reference, 1).wID, 7);
        assert!(info(reference, 1).fState.contains(MFS_CHECKED));
        assert!(info(reference, 2).fType.contains(MFT_SEPARATOR));
        assert_eq!(info(reference, 3).wID, 8);
        for policy in [
            MenuMetricPolicy::AppOwned(Density::Compact),
            MenuMetricPolicy::AppOwned(Density::Balanced),
            MenuMetricPolicy::AppOwned(Density::Roomy),
            MenuMetricPolicy::MixedShell,
            MenuMetricPolicy::AppOwned(Density::Balanced).with_high_contrast(true),
        ] {
            let mut bitmaps = Vec::new();
            let geometry = menu_bitmap_geometry(120, 20, policy);
            let menu = build_text_menu_with_geometry(&entries, &[7], geometry, &mut bitmaps);
            assert_eq!(GetMenuItemCount(Some(menu)), 4);
            for pos in 0..4 {
                let want = info(reference, pos);
                let got = info(menu, pos);
                assert_eq!(got.wID, want.wID);
                assert_eq!(got.fState, want.fState);
                assert_eq!(got.fType, want.fType);
                if pos == 2 || !policy.needs_menu_line() {
                    assert!(got.hbmpItem.is_invalid());
                } else {
                    assert_eq!(got.hbmpItem, bitmaps[0]);
                }
            }
            assert_eq!(bitmaps.len(), usize::from(policy.needs_menu_line()));
            DestroyMenu(menu).unwrap();
            for b in bitmaps {
                let _ = DeleteObject(b.into());
            }
        }
        DestroyMenu(reference).unwrap();
    }
}

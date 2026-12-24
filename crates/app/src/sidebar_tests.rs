use windows::Win32::UI::Input::KeyboardAndMouse::VK_A;

use super::*;

#[test]
fn row_at_screen_maps_screen_points() {
    use windows::Win32::Graphics::Gdi::ClientToScreen;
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
        let sb = create(parent, 7).unwrap();
        let _ = MoveWindow(sb, 0, 0, 220, 400, false);
        set_rows(
            sb,
            vec![row("Favorites", "C:/Users"), row("This PC", "C:\\")],
        );
        let r = layout(&state(sb).unwrap().rows, row_dpi(sb));
        let screen = |x: i32, y: i32| {
            let mut p = windows::Win32::Foundation::POINT { x, y };
            let _ = ClientToScreen(sb, &mut p);
            (p.x, p.y)
        };
        let (x, y) = screen(10, r[1].top + 2);
        assert_eq!(row_at_screen(sb, x, y), Some(1));
        let (x, y) = screen(10, 2);
        assert_eq!(row_at_screen(sb, x, y), None, "the first header");
        let _ = DestroyWindow(parent);
    }
}

fn row(section: &'static str, target: &str) -> Row {
    Row {
        identity: RowIdentity::shell(section, target),
        section,
        label: target.to_string(),
        target: target.to_string(),
        icon: None,
        pinned: false,
        plain: false,
    }
}

#[test]
fn step_rules() {
    let k = |n, f, key: u16, page| step(n, f, VIRTUAL_KEY(key), page);
    assert_eq!(k(5, None, VK_DOWN.0, 3), Some(0));
    assert_eq!(k(5, Some(0), VK_UP.0, 3), Some(0));
    assert_eq!(k(5, Some(4), VK_DOWN.0, 3), Some(4));
    assert_eq!(k(5, Some(2), VK_HOME.0, 3), Some(0));
    assert_eq!(k(5, Some(2), VK_END.0, 3), Some(4));
    assert_eq!(k(5, Some(1), VK_NEXT.0, 3), Some(4));
    assert_eq!(k(5, Some(4), VK_PRIOR.0, 3), Some(1));
    assert_eq!(k(0, None, VK_DOWN.0, 3), None);
    assert_eq!(k(5, Some(1), VK_A.0, 3), None);
}

#[test]
fn shown_rules() {
    assert_eq!(shown(0, 100, 128, 80), 48);
    assert_eq!(shown(200, 100, 128, 80), 100);
    assert_eq!(shown(90, 100, 128, 80), 90);
}

thread_local!(static NOTES: std::cell::RefCell<Vec<(u32, usize)>> = Default::default());

unsafe extern "system" fn record(
    h: HWND,
    m: u32,
    w: WPARAM,
    l: LPARAM,
    _: usize,
    _: usize,
) -> LRESULT {
    if m == WM_NOTIFY {
        NOTES.with_borrow_mut(|c| {
            c.push((
                (*(l.0 as *const NMHDR)).code,
                (*(l.0 as *const NmSidebar)).index,
            ))
        });
    }
    windows::Win32::UI::Shell::DefSubclassProc(h, m, w, l)
}

#[test]
fn keyboard_moves_picks_and_menus() {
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
        let sb = create(parent, 7).unwrap();
        let _ = MoveWindow(sb, 0, 0, 220, 400, false);
        let _ = windows::Win32::UI::Shell::SetWindowSubclass(parent, Some(record), 1, 0);
        set_rows(
            sb,
            vec![row("", "Alpha"), row("", "Beta"), row("", "Bravo")],
        );
        let key = |k: VIRTUAL_KEY| SendMessageW(sb, WM_KEYDOWN, Some(WPARAM(k.0 as usize)), None);
        key(VK_DOWN);
        key(VK_DOWN);
        assert_eq!(state(sb).unwrap().focus, Some(1));
        key(VK_RETURN);
        SendMessageW(sb, WM_CONTEXTMENU, Some(WPARAM(0)), Some(LPARAM(-1)));
        SendMessageW(
            sb,
            WM_CONTEXTMENU,
            Some(WPARAM(0)),
            Some(LPARAM(((5i32 as isize) << 16) | 5)),
        );
        assert_eq!(
            NOTES.with_borrow(|c| c.clone()),
            vec![(SN_PICK, 1), (SN_CONTEXT_KEY, 1)]
        );
        // MAKELPARAM(-1, -1) zero-extended, as a 64-bit lparam can carry it, is the keyboard's too.
        SendMessageW(
            sb,
            WM_CONTEXTMENU,
            Some(WPARAM(0)),
            Some(LPARAM(0xFFFF_FFFF)),
        );
        assert_eq!(
            NOTES.with_borrow(|c| c.len()),
            3,
            "(-1, -1) in the low 32 bits is a keyboard menu"
        );
        SendMessageW(sb, WM_CHAR, Some(WPARAM('b' as usize)), None);
        assert_eq!(state(sb).unwrap().focus, Some(2));
        SendMessageW(sb, WM_CHAR, Some(WPARAM('b' as usize)), None);
        assert_eq!(state(sb).unwrap().focus, Some(1));
        set_rows(sb, vec![row("", "Alpha")]);
        assert_eq!(state(sb).unwrap().focus, None);
        let _ = DestroyWindow(parent);
    }
}

#[test]
fn layout_sections_and_hit() {
    let rows = [row("Favorites", "a"), row("Favorites", "b"), row("This PC", "C:\\")];
    // Mock measurements: row 30, header 28 at 96 dpi. No real font is consulted.
    let r = layout_with(&rows, 96, 30, 28);
    // 8 top + 28 header, then rows of 30 (the injected test height); the next section adds 8 + 28.
    assert_eq!((r[0].top, r[0].bottom), (36, 66));
    assert_eq!(r[1].top, 66);
    assert_eq!(r[2].top, 96 + 8 + 28);
    assert_eq!(layout_with(&rows, 192, 60, 56)[0].top, 72);
    assert_eq!(hit(&r, 36), Some(0));
    assert_eq!(hit(&r, 95), Some(1));
    assert_eq!(hit(&r, 104), None, "a section header is no row");
    assert_eq!(hit(&r, 10), None);
    let top = [row("", "home"), row("Favorites", "a")];
    let r = layout_with(&top, 96, 30, 28);
    assert_eq!(
        (r[0].top, r[1].top),
        (8, 38 + 8 + 28),
        "an untitled first row has no header"
    );
}

#[test]
fn current_folder_or_nearest_ancestor() {
    let t = [
        "C:\\Users\\v\\Desktop",
        "C:\\",
        "D:\\",
        "C:\\Users\\v\\Desk",
        "::{20D04FE0-3AEA-1069-A2D8-08002B30309D}",
    ];
    let m = |cur: &str| best_match(t.iter().copied(), cur);
    assert_eq!(m("c:\\users\\V\\desktop"), Some(0));
    assert_eq!(m("C:\\Users\\v\\Desktop\\x\\y"), Some(0));
    assert_eq!(
        m("C:\\Users\\v\\Desktop2"),
        Some(1),
        "a name prefix is no ancestor"
    );
    assert_eq!(m("C:\\Windows"), Some(1));
    assert_eq!(m("::{20D04FE0-3AEA-1069-A2D8-08002B30309D}"), Some(4));
    assert_eq!(m("\\\\server\\share"), None);
}

#[test]
fn window_rows_select_and_row_tops() {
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
        let sb = create(parent, 7).unwrap();
        let _ = MoveWindow(sb, 0, 0, 220, 400, false);
        set_theme(sb, &Theme::dark());
        select(sb, "C:\\Windows");
        set_rows(
            sb,
            vec![row("Favorites", "C:\\Users"), row("This PC", "C:\\")],
        );
        assert_eq!(
            state(sb).unwrap().selected,
            Some(1),
            "selection follows the rows"
        );
        select(sb, "C:\\Users\\x");
        assert_eq!(state(sb).unwrap().selected, Some(0));
        assert_eq!(target(sb, 1), "C:\\");
        assert_eq!(target(sb, 9), "");
        assert_eq!(
            SendMessageW(sb, SM_ROW_TOP, Some(WPARAM(0)), None).0 as i32,
            layout(&state(sb).unwrap().rows, row_dpi(sb))[0].top
        );
        assert_eq!(SendMessageW(sb, SM_ROW_TOP, Some(WPARAM(5)), None).0, -1);
        assert_eq!(SendMessageW(sb, SM_ROW_TARGET, Some(WPARAM(1)), None).0, 3);
        let mut buf = [0u16; 8];
        let n = GetWindowTextW(sb, &mut buf) as usize;
        assert_eq!(String::from_utf16_lossy(&buf[..n]), "C:\\");
        assert_eq!(SendMessageW(sb, SM_ROW_TARGET, Some(WPARAM(5)), None).0, -1);
        set_rows(
            sb,
            vec![row("Favorites", "C:\\Users"), row("This PC", "C:\\")],
        );
        assert_eq!(state(sb).unwrap().rows.len(), 2);
        let _ = DestroyWindow(parent);
    }
}

#[test]
fn a_late_bookmark_answer_keeps_focus_and_scroll() {
    use windows::Win32::UI::Input::KeyboardAndMouse::{GetFocus, SetFocus};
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
        let sb = create(parent, 7).unwrap();
        let _ = MoveWindow(sb, 0, 0, 220, 200, false);
        let rows = |late_answered: bool| -> Vec<Row> {
            (0..40)
                .map(|i| Row {
                    plain: i == 30 && !late_answered,
                    ..row("Favorites", &format!("C:\\r{i}"))
                })
                .collect()
        };
        set_rows(sb, rows(false));
        let _ = SetFocus(Some(sb));
        let s = state(sb).unwrap();
        s.focus = Some(30);
        s.scroll = 500;
        let top = SendMessageW(sb, SM_ROW_TOP, Some(WPARAM(30)), None).0;
        let focus = GetFocus();
        set_rows(sb, rows(true));
        assert!(!is_plain(sb, 30), "the answered bookmark is a real row now");
        assert_eq!(state(sb).unwrap().focus, Some(30));
        assert_eq!(
            SendMessageW(sb, SM_ROW_TOP, Some(WPARAM(30)), None).0,
            top,
            "the scroll stays"
        );
        assert_eq!(GetFocus(), focus);
        let _ = DestroyWindow(parent);
    }
}

#[test]
fn the_scroll_bar_shows_only_when_rows_do_not_fit_and_rows_stay_where_they_are_hit() {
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
        let sb = create(parent, 7).unwrap();
        let _ = MoveWindow(sb, 0, 0, 220, 200, false);
        // Windows keeps WS_VSCROLL in the style while the bar shows.
        let shown = || GetWindowLongW(sb, GWL_STYLE) as u32 & WS_VSCROLL.0 != 0;
        set_rows(
            sb,
            (0..3).map(|i| row("Favorites", &format!("C:\\r{i}"))).collect(),
        );
        let _ = SendMessageW(sb, WM_SIZE, None, None);
        assert!(!shown(), "three rows fit: no bar");
        let mut full = RECT::default();
        let _ = GetClientRect(sb, &mut full);
        set_rows(
            sb,
            (0..40).map(|i| row("Favorites", &format!("C:\\r{i}"))).collect(),
        );
        let _ = SendMessageW(sb, WM_SIZE, None, None);
        let mut rc = RECT::default();
        let _ = GetClientRect(sb, &mut rc);
        assert!(
            shown() && rc.right < full.right,
            "forty do not: a bar, and the rows lose its width"
        );
        let before = SendMessageW(sb, SM_ROW_TOP, Some(WPARAM(0)), None).0 as i32;
        let _ = SendMessageW(sb, WM_VSCROLL, Some(WPARAM(SB_PAGEDOWN.0 as usize)), None);
        let after = SendMessageW(sb, SM_ROW_TOP, Some(WPARAM(0)), None).0 as i32;
        assert_eq!(
            before - after,
            rc.bottom,
            "a page down moves the rows a page"
        );
        assert_eq!(
            GetScrollPos(sb, SB_VERT),
            state(sb).unwrap().scroll,
            "the bar shows where the rows are"
        );
        // Clicks, drops and the drop mark find rows by screen point: the row drawn there.
        for i in [5usize, 12, 20] {
            let top = SendMessageW(sb, SM_ROW_TOP, Some(WPARAM(i)), None).0 as i32;
            if top < 0 || top + 4 > rc.bottom {
                continue;
            }
            let mut p = POINT {
                x: rc.right / 2,
                y: top + 4,
            };
            let _ = ClientToScreen(sb, &mut p);
            assert_eq!(row_at_screen(sb, p.x, p.y), Some(i), "row {i}");
        }
        // Screen readers get the same places.
        let mut t = access::Tree::default();
        acc_tree(sb, state(sb).unwrap(), &mut t);
        assert_eq!(
            t.items[12].rect.top,
            SendMessageW(sb, SM_ROW_TOP, Some(WPARAM(12)), None).0 as i32
        );
        assert!(t.items[12].rect.right <= rc.right);
        // End and Home reach the very ends, with the space around the rows.
        for (key, to) in
            [(VK_HOME, 0), (VK_END, state(sb).unwrap().bar.0 - rc.bottom), (VK_HOME, 0)]
        {
            let _ = SendMessageW(sb, WM_KEYDOWN, Some(WPARAM(key.0 as usize)), None);
            assert_eq!(state(sb).unwrap().scroll, to);
        }
        let _ = DestroyWindow(parent);
    }
}

thread_local! {
    static ACC_NOTES: std::cell::RefCell<Vec<(u32, usize)>> = const { std::cell::RefCell::new(Vec::new()) };
}

unsafe extern "system" fn rec_parent(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_NOTIFY {
        let nm = &*(lparam.0 as *const NmSidebar);
        ACC_NOTES.with(|n| n.borrow_mut().push((nm.hdr.code, nm.index)));
        return LRESULT(0);
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

#[test]
fn accessible_rows() {
    use fm_core::com::ComInit;

    use crate::acc_test::*;
    let _com = ComInit::sta();
    unsafe {
        let hinst = GetModuleHandleW(None).unwrap().into();
        let wc = WNDCLASSW {
            lpfnWndProc: Some(rec_parent),
            hInstance: hinst,
            lpszClassName: w!("FileboxSidebarAccParent"),
            ..Default::default()
        };
        RegisterClassW(&wc);
        let parent = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("FileboxSidebarAccParent"),
            PCWSTR::null(),
            WS_OVERLAPPEDWINDOW,
            0,
            0,
            800,
            600,
            None,
            None,
            Some(hinst),
            None,
        )
        .unwrap();
        let sb = create(parent, 7).unwrap();
        let _ = MoveWindow(sb, 0, 0, 220, 400, false);
        set_rows(
            sb,
            vec![row("Favorites", "C:\\Users"), row("This PC", "C:\\")],
        );
        select(sb, "C:\\Users\\x");
        let acc = object(sb);
        let k = kids(&acc);
        assert_eq!(
            k.iter().map(|k| k.name.as_str()).collect::<Vec<_>>(),
            ["C:\\Users", "C:\\"]
        );
        assert_eq!(
            k.iter().map(|k| k.description.as_str()).collect::<Vec<_>>(),
            ["Favorites", "This PC"]
        );
        assert!(k.iter().all(|k| k.role == ROLE_SYSTEM_LISTITEM));
        assert_ne!(k[0].state & STATE_SYSTEM_SELECTED, 0);
        assert_eq!(k[1].state & STATE_SYSTEM_SELECTED, 0);
        let r = layout(&state(sb).unwrap().rows, row_dpi(sb));
        let mut client = RECT::default();
        let _ = GetClientRect(sb, &mut client);
        let want = screen(
            sb,
            RECT {
                left: client.left,
                top: r[1].top,
                right: client.right,
                bottom: r[1].bottom,
            },
        );
        assert_eq!(
            (
                k[1].rect.left,
                k[1].rect.top,
                k[1].rect.right,
                k[1].rect.bottom
            ),
            (want.left, want.top, want.right, want.bottom)
        );
        let r0 = root(&acc);
        assert_eq!(
            (r0.name.as_str(), r0.role),
            ("Navigation pane", ROLE_SYSTEM_LIST)
        );
        assert_eq!(
            uia_kids(sb).iter().map(|k| (k.0.as_str(), k.1, k.2)).collect::<Vec<_>>(),
            [("C:\\Users", 1, 2), ("C:\\", 2, 2)]
        );
        ACC_NOTES.with(|n| n.borrow_mut().clear());
        invoke(&acc, 2).unwrap();
        assert_eq!(ACC_NOTES.with(|n| n.borrow().clone()), [(SN_PICK, 1)]);
        ACC_NOTES.with(|n| n.borrow_mut().clear());
        let y = SendMessageW(sb, SM_ROW_TOP, Some(WPARAM(1)), None).0 as isize + 2;
        SendMessageW(
            sb,
            WM_LBUTTONDOWN,
            Some(WPARAM(1)),
            Some(LPARAM(10 | (y << 16))),
        );
        SendMessageW(
            sb,
            WM_LBUTTONUP,
            Some(WPARAM(0)),
            Some(LPARAM(10 | (y << 16))),
        );
        assert_eq!(
            ACC_NOTES.with(|n| n.borrow().clone()),
            [(SN_PICK, 1)],
            "the same record as a click"
        );
        assert_eq!(
            state(sb).unwrap().focus,
            Some(1),
            "a click moves the keyboard to the row clicked"
        );
        let hk = hook();
        select(sb, "C:\\");
        assert!(hk.take().contains(&(EVENT_OBJECT_SELECTION, sb, 2)));
        drop(hk);
        let _ = DestroyWindow(parent);
        assert_eq!(
            acc.accChildCount().unwrap_err().code(),
            windows::Win32::Foundation::CO_E_OBJNOTCONNECTED
        );
    }
}

#[test]
fn flat_highlight_insets_do_not_change_hit_geometry() {
    let rows = [row("", "a"), row("", "b")];
    for (dpi, width, height, expected) in [(96, 220, 24, (2, 1)), (192, 440, 48, (4, 2))] {
        let r = layout_with(&rows, dpi, height, 0);
        let visual = highlight_rect(width, r[0].top, r[0].bottom, dpi).unwrap();
        assert_eq!((visual.left, visual.top - r[0].top), expected);
        assert_eq!(
            (width - visual.right, r[0].bottom - visual.bottom),
            expected
        );
        assert_eq!(
            hit(&r, r[0].top),
            Some(0),
            "upper visual gutter remains clickable"
        );
        assert_eq!(
            hit(&r, r[0].bottom - 1),
            Some(0),
            "lower visual gutter remains clickable"
        );
        assert_eq!(hit(&r, r[0].bottom), Some(1));
    }
    assert!(highlight_rect(3, 0, 24, 96).is_none());
}

#[test]
fn keyboard_moves_focus_without_changing_current_navigation() {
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
        let sb = create(parent, 7).unwrap();
        let _ = MoveWindow(sb, 0, 0, 220, 400, false);
        set_rows(sb, vec![row("", "a"), row("", "b")]);
        select(sb, "a");
        let top = layout(&state(sb).unwrap().rows, row_dpi(sb))[0].top;
        SendMessageW(
            sb,
            WM_LBUTTONDOWN,
            Some(WPARAM(1)),
            Some(LPARAM(((top + 1) as isize) << 16)),
        );
        assert!(!state(sb).unwrap().keyboard_focus);
        assert_eq!(state(sb).unwrap().selected, Some(0));
        // A keyboard movement changes focus but is not a navigation action.
        SendMessageW(sb, WM_KEYDOWN, Some(WPARAM(VK_DOWN.0 as usize)), None);
        assert!(state(sb).unwrap().keyboard_focus);
        assert_eq!(state(sb).unwrap().focus, Some(1));
        assert_eq!(state(sb).unwrap().selected, Some(0));
        let _ = DestroyWindow(parent);
    }
}

#[test]
fn color_shortcuts_have_explicit_roles_without_a_collapse_row() {
    let rows = color_rows();
    assert_eq!(rows.len(), ColorLabel::ALL.len());
    assert!(rows.iter().all(|r| r.plain && r.icon.is_none()));
    for (i, color) in ColorLabel::ALL.into_iter().enumerate() {
        assert_eq!(rows[i].target, color_target(color));
        assert_eq!(color_at(3, 3 + i), Some(color));
    }
    assert_eq!(color_at(3, 2), None);
    assert_eq!(color_at(1, 0), None);
}

#[test]
fn color_footer_is_pinned_hit_tested_and_accessible_while_places_scroll() {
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
        let sb = create(parent, 7).unwrap();
        let _ = MoveWindow(sb, 0, 0, 220, 300, false);
        let places = |n| (0..n).map(|i| row("Favorites", &format!("C:\\r{i}"))).collect();
        set_places(sb, places(40));
        let _ = SendMessageW(sb, WM_SIZE, None, None);
        let before = state(sb).unwrap().footer.unwrap();
        assert_eq!(state(sb).unwrap().rows.len(), 40 + ColorLabel::ALL.len());
        assert_eq!(state(sb).unwrap().rects.len(), 40);
        let first_top = SendMessageW(sb, SM_ROW_TOP, Some(WPARAM(0)), None).0;
        let _ = SendMessageW(sb, WM_VSCROLL, Some(WPARAM(SB_PAGEDOWN.0 as usize)), None);
        assert!(state(sb).unwrap().scroll > 0);
        assert_ne!(
            SendMessageW(sb, SM_ROW_TOP, Some(WPARAM(0)), None).0,
            first_top
        );
        assert_eq!(state(sb).unwrap().footer, Some(before));
        let mut t = access::Tree::default();
        acc_tree(sb, state(sb).unwrap(), &mut t);
        for (i, color) in ColorLabel::ALL.into_iter().enumerate() {
            let index = 40 + i;
            let cell = before.cell(i).unwrap();
            let mut point = POINT {
                x: cell.x + cell.w / 2,
                y: cell.y + cell.h / 2,
            };
            let _ = ClientToScreen(sb, &mut point);
            assert_eq!(row_at_screen(sb, point.x, point.y), Some(index));
            assert_eq!(pick_color(sb, index), ColorPick::Color(color));
            assert!(is_plain(sb, index));
            assert_eq!(t.items[index].rect, crate::ui::native_rect(cell));
            assert_eq!(t.items[index].name, crate::tags::color_name(Some(color)));
        }
        select_current(sb, "", Some(ColorLabel::Blue));
        let s = state(sb).unwrap();
        let blue = ColorLabel::ALL.iter().position(|&c| c == ColorLabel::Blue).unwrap();
        assert_eq!(s.selected, Some(40 + blue));
        s.focus = Some(40 + blue);
        set_places(sb, places(41));
        assert_eq!(state(sb).unwrap().focus, Some(41 + blue));
        assert_eq!(state(sb).unwrap().selected, Some(41 + blue));
        // Keyboard End and leading arrow stay in the footer and do not
        // scroll the file tree. Enter remains the same SN_PICK action.
        let before_scroll = state(sb).unwrap().scroll;
        let _ = SendMessageW(sb, WM_KEYDOWN, Some(WPARAM(VK_END.0 as usize)), None);
        assert_eq!(
            state(sb).unwrap().focus,
            Some(41 + ColorLabel::ALL.len() - 1)
        );
        let key = crate::rtl::key(VK_LEFT);
        let _ = SendMessageW(sb, WM_KEYDOWN, Some(WPARAM(key.0 as usize)), None);
        assert_eq!(
            state(sb).unwrap().focus,
            Some(41 + ColorLabel::ALL.len() - 2)
        );
        assert_eq!(state(sb).unwrap().scroll, before_scroll);

        // A narrower sidebar wraps instead of dropping buttons.
        let _ = MoveWindow(sb, 0, 0, 125, 300, false);
        let s = state(sb).unwrap();
        s.sync(sb);
        let compact = s.footer.unwrap();
        assert!(compact.columns < ColorLabel::ALL.len());
        for i in 0..ColorLabel::ALL.len() {
            assert!(compact.cell(i).is_some());
        }
        let _ = DestroyWindow(parent);
    }
}

#[test]
fn places_refresh_retains_identity_and_never_reinterprets_a_removed_focus_as_color() {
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
        let sb = create(parent, 7).unwrap();
        let _ = MoveWindow(sb, 0, 0, 220, 300, false);
        let _ = windows::Win32::UI::Shell::SetWindowSubclass(parent, Some(record), 1, 0);
        NOTES.with_borrow_mut(|n| n.clear());
        let places =
            |n| -> Vec<Row> { (0..n).map(|i| row("Favorites", &format!("C:\\r{i}"))).collect() };
        set_places(sb, places(40));
        state(sb).unwrap().focus = Some(39);
        let mut reordered = places(40);
        reordered.swap(0, 39);
        set_places(sb, reordered);
        assert_eq!(state(sb).unwrap().focus, Some(0));
        assert_eq!(target(sb, 0), "C:\\r39");
        SendMessageW(sb, WM_KEYDOWN, Some(WPARAM(VK_RETURN.0 as usize)), None);
        assert_eq!(NOTES.with_borrow(|n| n.clone()), [(SN_PICK, 0)]);
        // The formerly focused row number now names a footer action.
        set_places(sb, places(40));
        assert_eq!(state(sb).unwrap().focus, Some(39));
        set_places(sb, places(35));
        assert_eq!(pick_color(sb, 39), ColorPick::Color(ColorLabel::ALL[4]));
        assert_eq!(state(sb).unwrap().focus, None);
        SendMessageW(sb, WM_KEYDOWN, Some(WPARAM(VK_RETURN.0 as usize)), None);
        assert_eq!(NOTES.with_borrow(|n| n.clone()), [(SN_PICK, 0)]);
        let _ = DestroyWindow(parent);
    }
}

#[test]
fn refresh_distinguishes_roles_and_preserves_a_resolving_bookmark() {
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
        let sb = create(parent, 7).unwrap();
        let bookmark = |target: &str, plain| Row {
            identity: RowIdentity::Bookmark {
                label: "Reports".into(),
                stored_target: "C:\\REPORT".into(),
            },
            plain,
            label: "Reports".into(),
            ..row("Favorites", target)
        };
        let quick = |pinned| Row {
            identity: RowIdentity::QuickAccess("c:\\report".into()),
            pinned,
            ..row("Favorites", "C:\\report")
        };
        set_places(sb, vec![bookmark("C:\\REPORT", true), quick(false)]);
        state(sb).unwrap().focus = Some(0);
        set_places(sb, vec![quick(true), bookmark("C:\\Report", false)]);
        assert_eq!(state(sb).unwrap().focus, Some(1));
        assert!(!is_plain(sb, 1));
        // Removing the bookmark must not focus the Quick Access row for
        // the same parsing target; it owns a different context action.
        set_places(sb, vec![quick(true)]);
        assert_eq!(state(sb).unwrap().focus, None);
        state(sb).unwrap().focus = Some(0);
        set_places(sb, vec![quick(false)]);
        assert_eq!(state(sb).unwrap().focus, Some(0));
        // Reusing a bookmark key for a different configured target does
        // not keep the old focus even if the label did not change.
        let changing = |stored_target: &str| Row {
            identity: RowIdentity::Bookmark {
                label: "Reports".into(),
                stored_target: stored_target.into(),
            },
            ..row("Favorites", stored_target)
        };
        set_places(sb, vec![changing("D:\\old")]);
        state(sb).unwrap().focus = Some(0);
        set_places(sb, vec![changing("D:\\new")]);
        assert_eq!(state(sb).unwrap().focus, None);
        set_places(sb, vec![quick(false)]);
        state(sb).unwrap().focus = Some(0);
        // Ambiguous duplicate identities also clear the focus.
        set_places(sb, vec![quick(false), quick(false)]);
        assert_eq!(state(sb).unwrap().focus, None);
        let _ = DestroyWindow(parent);
    }
}

use super::*;

#[test]
fn hover_switch_rules() {
    assert_eq!(hover_switch(Some(1), Some(1), 0, true), Some(1));
    assert_eq!(
        hover_switch(Some(1), Some(1), 1, true),
        None,
        "already active"
    );
    assert_eq!(hover_switch(Some(1), Some(0), 0, true), None, "moved off");
    assert_eq!(hover_switch(Some(1), Some(1), 0, false), None, "dropped");
    assert_eq!(hover_switch(None, Some(1), 0, true), None);
}

#[test]
fn tab_at_screen_and_drag_hover() {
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
        let tabs = create(parent, 7).unwrap();
        add(tabs, "a");
        add(tabs, "b");
        let _ = MoveWindow(tabs, 0, 0, 600, 36, false);
        let l = layout(2, 600, theme::text_dpi(GetDpiForWindow(tabs)));
        let center = |r: RECT| {
            let mut p = windows::Win32::Foundation::POINT {
                x: (r.left + r.right) / 2,
                y: (r.top + r.bottom) / 2,
            };
            let _ = ClientToScreen(tabs, &mut p);
            p
        };
        let p = center(l.rect(1));
        assert_eq!(tab_at_screen(tabs, p.x, p.y), Some(1));
        let p = center(l.new_rect());
        assert_eq!(tab_at_screen(tabs, p.x, p.y), None);
        drag_hover(tabs, Some(1));
        assert_eq!((*state(tabs)).drag_hover, Some(1));
        drag_hover(tabs, None);
        assert_eq!((*state(tabs)).drag_hover, None);
        let _ = DestroyWindow(parent);
    }
}

#[test]
fn moved_rules() {
    assert_eq!((moved(0, 0, 2), moved(1, 0, 2), moved(2, 0, 1)), (2, 0, 2));
    assert_eq!((moved(0, 2, 0), moved(3, 2, 0), moved(1, 1, 1)), (1, 3, 1));
}

#[test]
fn torn_out_rules() {
    let win = RECT {
        left: 100,
        top: 100,
        right: 500,
        bottom: 400,
    };
    assert!(
        torn_out(win, 99, 200)
            && torn_out(win, 500, 200)
            && torn_out(win, 200, 99)
            && torn_out(win, 200, 400)
    );
    assert!(!torn_out(win, 100, 100) && !torn_out(win, 499, 399));
}

#[test]
fn slot_clamps() {
    let l = layout(3, 1000, 96);
    assert_eq!(
        (l.slot(-5), l.slot(179), l.slot(180), l.slot(5000)),
        (0, 0, 1, 2)
    );
    assert_eq!(layout(0, 1000, 96).slot(10), 0);
}

fn lp(x: i32, y: i32) -> LPARAM {
    LPARAM(((y as u16 as isize) << 16) | (x as u16 as isize))
}

/// A parent with a 600 px strip of tabs "a", "b", "c".
unsafe fn strip3() -> (HWND, HWND, TabLayout) {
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
    let tabs = create(parent, 7).unwrap();
    for t in ["a", "b", "c"] {
        add(tabs, t);
    }
    let _ = MoveWindow(tabs, 0, 0, 600, 36, false);
    (
        parent,
        tabs,
        layout(3, 600, theme::text_dpi(GetDpiForWindow(tabs))),
    )
}

fn center(r: RECT) -> (i32, i32) {
    ((r.left + r.right) / 2, (r.top + r.bottom) / 2)
}

#[test]
fn drag_reorders() {
    unsafe {
        let (parent, tabs, l) = strip3();
        let (x0, y0) = center(l.rect(0));
        let (x2, y2) = center(l.rect(2));
        SendMessageW(tabs, WM_LBUTTONDOWN, Some(WPARAM(1)), Some(lp(x0, y0)));
        SendMessageW(tabs, WM_MOUSEMOVE, Some(WPARAM(1)), Some(lp(x2, y2)));
        SendMessageW(tabs, WM_LBUTTONUP, Some(WPARAM(0)), Some(lp(x2, y2)));
        assert_eq!((*state(tabs)).titles, ["b", "c", "a"]);
        assert_eq!(active(tabs), 2);
        assert!((*state(tabs)).press.is_none());
        let _ = DestroyWindow(parent);
    }
}

thread_local!(static CODES: std::cell::RefCell<Vec<u32>> = Default::default());

unsafe extern "system" fn record(
    h: HWND,
    m: u32,
    w: WPARAM,
    l: LPARAM,
    _: usize,
    _: usize,
) -> LRESULT {
    if m == WM_NOTIFY {
        CODES.with_borrow_mut(|c| c.push((*(l.0 as *const NMHDR)).code));
    }
    windows::Win32::UI::Shell::DefSubclassProc(h, m, w, l)
}

thread_local!(static NOTES: std::cell::RefCell<Vec<(u32, usize)>> = Default::default());

unsafe extern "system" fn record_nm(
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
                (*(l.0 as *const NmTab)).index,
            ))
        });
    }
    windows::Win32::UI::Shell::DefSubclassProc(h, m, w, l)
}

#[test]
fn keyboard_switches_and_menus() {
    use windows::Win32::UI::Input::KeyboardAndMouse::{VK_END, VK_HOME, VK_RIGHT};
    unsafe {
        let (parent, tabs, _) = strip3();
        let _ = windows::Win32::UI::Shell::SetWindowSubclass(parent, Some(record_nm), 2, 0);
        let key = |k| SendMessageW(tabs, WM_KEYDOWN, Some(WPARAM(k as usize)), None);
        let seen = || NOTES.with_borrow(|c| c.clone());
        assert_eq!(active(tabs), 0);
        key(VK_RIGHT.0);
        assert_eq!((active(tabs), seen()), (1, vec![(TN_SELECT, 1)]));
        key(VK_RIGHT.0);
        key(VK_RIGHT.0);
        assert_eq!(
            (active(tabs), seen().len()),
            (2, 2),
            "the second Right is clamped and silent"
        );
        key(VK_END.0);
        assert_eq!(seen().len(), 2, "End on the last tab notifies nothing");
        key(VK_HOME.0);
        assert_eq!((active(tabs), seen().len()), (0, 3));
        SendMessageW(tabs, WM_CONTEXTMENU, Some(WPARAM(0)), Some(LPARAM(-1)));
        assert_eq!(seen().last(), Some(&(TN_CONTEXT_KEY, 0)));
        SendMessageW(tabs, WM_CONTEXTMENU, Some(WPARAM(0)), Some(lp(5, 5)));
        assert_eq!(
            seen().len(),
            4,
            "a pointer-placed menu message is the mouse's"
        );
        // MAKELPARAM(-1, -1) zero-extended, as a 64-bit lparam can carry it, is the keyboard's too.
        SendMessageW(
            tabs,
            WM_CONTEXTMENU,
            Some(WPARAM(0)),
            Some(LPARAM(0xFFFF_FFFF)),
        );
        assert_eq!(
            seen().len(),
            5,
            "(-1, -1) in the low 32 bits is a keyboard menu"
        );
        let _ = DestroyWindow(parent);
    }
}

#[test]
fn menu_point_under_tab() {
    unsafe {
        let (parent, tabs, l) = strip3();
        let mut p = POINT {
            x: l.rect(1).left,
            y: l.rect(1).bottom,
        };
        let _ = ClientToScreen(tabs, &mut p);
        let got = menu_point(tabs, 1);
        assert_eq!((got.x, got.y), (p.x, p.y));
        let _ = DestroyWindow(parent);
    }
}

#[test]
fn only_a_release_outside_the_window_tears() {
    unsafe {
        let (parent, tabs, l) = strip3();
        let _ = windows::Win32::UI::Shell::SetWindowSubclass(parent, Some(record), 1, 0);
        let (x, y) = center(l.rect(0));
        for to in [300, 900] {
            SendMessageW(tabs, WM_LBUTTONDOWN, Some(WPARAM(1)), Some(lp(x, y)));
            SendMessageW(tabs, WM_MOUSEMOVE, Some(WPARAM(1)), Some(lp(x, to)));
            SendMessageW(tabs, WM_LBUTTONUP, Some(WPARAM(0)), Some(lp(x, to)));
        }
        // 300 px under the strip is still in the 600 px window; 900 is below it.
        assert_eq!(
            CODES.with_borrow(|c| c.iter().filter(|&&c| c == TN_TEAR).count()),
            1
        );
        let _ = DestroyWindow(parent);
    }
}

#[test]
fn click_without_move_keeps_order() {
    unsafe {
        let (parent, tabs, l) = strip3();
        set_active(tabs, 1);
        let (x, y) = center(l.rect(0));
        SendMessageW(tabs, WM_LBUTTONDOWN, Some(WPARAM(1)), Some(lp(x, y)));
        SendMessageW(tabs, WM_LBUTTONUP, Some(WPARAM(0)), Some(lp(x, y)));
        assert_eq!((*state(tabs)).titles, ["a", "b", "c"]);
        assert_eq!(active(tabs), 0);
        let _ = DestroyWindow(parent);
    }
}

fn pump() {
    unsafe {
        let mut m = MSG::default();
        while PeekMessageW(&mut m, None, 0, 0, PM_REMOVE).as_bool() {
            let _ = TranslateMessage(&m);
            DispatchMessageW(&m);
        }
    }
}

#[test]
fn layout_three_tabs() {
    let l = layout(3, 1000, 96);
    let r0 = l.rect(0);
    assert_eq!((r0.left, r0.right - r0.left), (0, 180));
    assert_eq!(l.new_rect().left, l.rect(2).right);
    // Mock measurements (font em 40/3, line 18): no real font is consulted.
    assert_eq!(height_with(96, 40.0 / 3.0, 18), 30);
    assert_eq!(height_with(192, 40.0 / 3.0, 18), 60);
}

#[test]
fn layout_many_tabs_min_width() {
    // Design min-width 132 at this width; 90 in a window at most 850 wide.
    let l = layout(20, 1000, 96);
    let r = l.rect(0);
    assert!(r.right - r.left >= 132);
    let narrow = layout(20, 800, 96);
    let shown: Vec<i32> = (0..20)
        .filter(|&i| narrow.is_shown(i))
        .map(|i| narrow.rect(i).right - narrow.rect(i).left)
        .collect();
    assert!(shown.iter().all(|&w| w >= 90), "{shown:?}");
}

#[test]
fn pill_gap_and_padding_follow_the_design() {
    // 3 DIP between neighbouring pills, first shown tab flush left, full
    // band height; close square one 12 DIP padding from the trailing edge.
    let l = layout(3, 1000, 96);
    let (a, b) = (l.pill_rect(0), l.pill_rect(1));
    assert_eq!((a.left, b.left - a.right), (0, 3));
    assert_eq!((a.top, a.bottom), (0, l.rect(0).bottom));
    let c = l.close_rect(0);
    assert_eq!(l.rect(0).right - c.right, 12);
    assert_eq!(
        l.pill_rect(9),
        RECT::default(),
        "off-strip tab paints nothing"
    );
}

#[test]
fn overflow_keeps_the_active_tab_and_both_buttons() {
    // 20 tabs in 1000 px: + and All take 72, 7 whole tabs of 132+ fit; the active one is always among them.
    let l = layout_at(20, 1000, 96, 100, 15, 0);
    assert_eq!(
        (l.first(), (0..20).filter(|&i| l.is_shown(i)).count()),
        (9, 7)
    );
    assert!(l.is_shown(9) && l.is_shown(15) && !l.is_shown(8) && !l.is_shown(16));
    assert_eq!(
        l.rect(8),
        RECT::default(),
        "no click target for a tab off the strip"
    );
    let (a, n) = (l.all_rect(), l.new_rect());
    assert_eq!(
        (a.right - a.left, n.left, n.right - n.left),
        (36, a.right, 36)
    );
    assert!(n.right <= 1000 && l.rect(15).right <= a.left);
    assert_eq!(l.hit(a.left + 2, 5), Hit::All);
    assert_eq!(l.hit(n.left + 2, 5), Hit::New);
    // Equal widths, the remainder to the first ones.
    let w: Vec<i32> = (9..16).map(|i| l.rect(i).right - l.rect(i).left).collect();
    assert_eq!(w.iter().sum::<i32>(), 1000 - 72);
    assert!(w.iter().all(|&x| x == 132 || x == 133) && w[0] >= w[6]);
    // Moving the active tab left shifts the window only as far as needed; the start keeps it.
    assert_eq!(layout_at(20, 1000, 96, 100, 7, 5).first(), 5);
    assert_eq!(layout_at(20, 1000, 96, 100, 2, 5).first(), 2);
    assert_eq!(layout_at(20, 1000, 96, 100, 19, 0).first(), 13);
    // Too narrow even for one: one tab still shows.
    assert_eq!(
        (0..20)
            .filter(|&i| layout_at(20, 100, 96, 100, 3, 0).is_shown(i))
            .collect::<Vec<_>>(),
        vec![3]
    );
}

#[test]
fn six_tabs_fit_at_large_text_and_display_scale() {
    // The audit's window at 120 DPI and 225 %: no All button, every tab and + on the strip, no text scaling of widths.
    let l = layout_at(6, 1224, 120, 225, 5, 0);
    assert_eq!(l.all_rect(), RECT::default());
    assert!((0..6).all(|i| l.is_shown(i)) && l.new_rect().right <= 1224);
    assert_eq!(
        (
            l.rect(0).right - l.rect(0).left,
            l.rect(5).right - l.rect(5).left
        ),
        (197, 196),
        "(1224 - 45) / 6, under the 275 px cap, the 3 px left over to the first"
    );
    // The cap: 180 at 100 %, 220 at 225 % (at 96 DPI).
    assert_eq!(
        (
            layout_at(2, 2000, 96, 100, 0, 0).rect(0).right,
            layout_at(2, 2000, 96, 225, 0, 0).rect(0).right
        ),
        (180, 220)
    );
    // The close button is a 24 px square 12 px (the design padding) from the trailing edge, at any text size.
    let c = layout_at(2, 2000, 96, 225, 0, 0).close_rect(0);
    assert_eq!((c.right - c.left, 220 - c.right), (24, 12));
}

#[test]
fn hit_testing() {
    let l = layout(3, 1000, 96);
    let c = l.close_rect(1);
    assert_eq!(l.hit(c.left + 2, c.top + 2), Hit::Close(1));
    assert_eq!(l.hit(l.rect(1).left + 5, 5), Hit::Tab(1));
    let n = l.new_rect();
    assert_eq!(l.hit(n.left + 2, 5), Hit::New);
    assert_eq!(l.hit(n.right + 50, 5), Hit::None);
    assert_eq!(layout(0, 1000, 96).hit(100, 5), Hit::None);
}

#[test]
fn create_add_remove() {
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
        let tabs = create(parent, 7).unwrap();
        assert_eq!(add(tabs, "a"), 0);
        assert_eq!(add(tabs, "b"), 1);
        assert_eq!(count(tabs), 2);
        set_active(tabs, 1);
        assert_eq!(active(tabs), 1);
        set_title(tabs, 0, "renamed");
        set_theme(tabs, &Theme::dark());
        move_tab(tabs, 0, 1);
        assert_eq!(
            ((*state(tabs)).titles.clone(), active(tabs)),
            (vec!["b".to_string(), "renamed".to_string()], 0)
        );
        pump();
        remove(tabs, 0);
        assert_eq!((active(tabs), count(tabs)), (0, 1));
        pump();
        let _ = DestroyWindow(parent);
    }
}

#[test]
fn contrast_active_tab_is_outlined() {
    use windows::Win32::Graphics::Gdi::{COLOR_WINDOW, COLOR_WINDOWTEXT};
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
        let tabs = create(parent, 7).unwrap();
        add(tabs, "a");
        add(tabs, "b");
        set_active(tabs, 1);
        let t = theme::effective_theme(&Theme::light(), true, |i| {
            if i == COLOR_WINDOW {
                0xFFFFFF
            } else if i == COLOR_WINDOWTEXT {
                0
            } else {
                0x0000FF
            }
        });
        set_theme(tabs, &t);
        let h = height(96);
        let dc = CreateCompatibleDC(None);
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: 400,
                biHeight: -h,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits = std::ptr::null_mut();
        let bmp = CreateDIBSection(Some(dc), &info, DIB_RGB_COLORS, &mut bits, None, 0).unwrap();
        let old = SelectObject(dc, bmp.into());
        let lay = layout(2, 400, 96);
        draw(dc, &*state(tabs), &lay, 96, 400, h);
        let _ = GdiFlush();
        let px = std::slice::from_raw_parts(bits as *const u32, (400 * h) as usize);
        // Sample from the painted pill's own edge (pill_rect is the
        // geometry truth; the slot rect's inset is not fixed).
        let r = lay.pill_rect(1);
        let (left, y) = (r.left, (r.top + r.bottom) / 2);
        let at = |x: i32| px[(y * 400 + x) as usize] & 0xFF_FFFF;
        assert_eq!(
            (at(left), at(left + 1)),
            (0, 0),
            "the outline is the text color"
        );
        assert_eq!(at(left + 6), 0xFF_FFFF, "inside the pill");
        SelectObject(dc, old);
        let _ = DeleteObject(bmp.into());
        let _ = DeleteDC(dc);
        let _ = DestroyWindow(parent);
    }
}

#[test]
fn accessible_tabs_and_new_button() {
    use rexplorer_core::com::ComInit;

    use crate::acc_test::*;
    let _com = ComInit::sta();
    unsafe {
        let (parent, tabs, l) = strip3();
        let _ = windows::Win32::UI::Shell::SetWindowSubclass(parent, Some(record_nm), 2, 0);
        let acc = object(tabs);
        let k = kids(&acc);
        assert_eq!(
            k.iter().map(|k| k.name.as_str()).collect::<Vec<_>>(),
            ["a", "b", "c", "New tab"]
        );
        assert_eq!(
            k.iter().map(|k| k.role).collect::<Vec<_>>(),
            [
                ROLE_SYSTEM_PAGETAB,
                ROLE_SYSTEM_PAGETAB,
                ROLE_SYSTEM_PAGETAB,
                ROLE_SYSTEM_PUSHBUTTON
            ]
        );
        assert_eq!(
            k.iter().map(|k| k.state & STATE_SYSTEM_SELECTED != 0).collect::<Vec<_>>(),
            [true, false, false, false]
        );
        #[allow(clippy::needless_range_loop)] // i also indexes l.rect(i), not only k
        for i in 0..3 {
            let r = screen(tabs, l.rect(i));
            assert_eq!(
                (
                    k[i].rect.left,
                    k[i].rect.top,
                    k[i].rect.right,
                    k[i].rect.bottom
                ),
                (r.left, r.top, r.right, r.bottom)
            );
        }
        let r = screen(tabs, l.new_rect());
        assert_eq!((k[3].rect.left, k[3].rect.right), (r.left, r.right));
        let r0 = root(&acc);
        assert_eq!(
            (r0.name.as_str(), r0.role),
            ("Tabs", ROLE_SYSTEM_PAGETABLIST)
        );
        // A screen reader's "2 of 3": New tab is not one of the tabs.
        assert_eq!(
            uia_kids(tabs).iter().map(|k| (k.0.as_str(), k.1, k.2)).collect::<Vec<_>>(),
            [("a", 1, 3), ("b", 2, 3), ("c", 3, 3), ("New tab", 0, 0)]
        );
        NOTES.with_borrow_mut(|c| c.clear());
        invoke(&acc, 2).unwrap();
        assert_eq!(NOTES.with_borrow(|c| c.clone()), [(TN_SELECT, 1)]);
        assert_eq!(active(tabs), 1);
        set_active(tabs, 0);
        NOTES.with_borrow_mut(|c| c.clear());
        let (x, y) = center(l.rect(1));
        SendMessageW(tabs, WM_LBUTTONDOWN, Some(WPARAM(1)), Some(lp(x, y)));
        SendMessageW(tabs, WM_LBUTTONUP, Some(WPARAM(0)), Some(lp(x, y)));
        assert_eq!(
            NOTES.with_borrow(|c| c.clone()),
            [(TN_SELECT, 1)],
            "the same record as a click"
        );
        NOTES.with_borrow_mut(|c| c.clear());
        invoke(&acc, 4).unwrap();
        assert_eq!(NOTES.with_borrow(|c| c.clone()), [(TN_NEW, 0)]);
        let hk = hook();
        set_active(tabs, 2);
        assert!(hk.take().contains(&(EVENT_OBJECT_SELECTION, tabs, 3)));
        set_active(tabs, 2);
        assert!(hk.take().is_empty(), "no event when nothing changed");
        set_title(tabs, 0, "x");
        assert!(hk.take().contains(&(EVENT_OBJECT_NAMECHANGE, tabs, 1)));
        add(tabs, "d");
        assert!(hk.take().contains(&(EVENT_OBJECT_REORDER, tabs, 0)));
        drop(hk);
        let _ = DestroyWindow(parent);
        assert_eq!(
            acc.accChildCount().unwrap_err().code(),
            windows::Win32::Foundation::CO_E_OBJNOTCONNECTED
        );
    }
}

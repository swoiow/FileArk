use super::*;

#[test]
fn crumb_at_screen_only_crumbs() {
    unsafe {
        let parent = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("STATIC"),
            windows::core::PCWSTR::null(),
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
        let h = create(parent, 7).unwrap();
        let _ = MoveWindow(h, 0, 0, 600, 32, false);
        let l = layout(&[40, 50], 10, 8, 500, i32::MAX);
        let (c1, chevron0) = (l.items[1].0, l.items[0].1);
        state(h).unwrap().layout = l;
        state(h).unwrap().origin = 30;
        let screen = |x: i32| {
            let mut p = windows::Win32::Foundation::POINT { x, y: 5 };
            let _ = ClientToScreen(h, &mut p);
            p
        };
        let p = screen(30 + c1.left + 1);
        assert_eq!(crumb_at_screen(h, p.x, p.y), Some(1));
        let p = screen(30 + chevron0.left + 1);
        assert_eq!(crumb_at_screen(h, p.x, p.y), None, "a chevron");
        // A trimmed crumb's tooltip: new crumbs drop the tools holding the old names, even at the same index and rect.
        let want = vec![(
            0,
            RECT {
                left: 30,
                top: 0,
                right: 70,
                bottom: 32,
            },
        )];
        sync_tips(h, state(h).unwrap(), want.clone());
        assert_eq!(state(h).unwrap().tips, want);
        set_crumbs(h, &["Other".into(), "Folder".into()]);
        assert!(state(h).unwrap().tips.is_empty());
        let _ = DestroyWindow(parent);
    }
}

#[test]
fn layout_all_fit() {
    let l = layout(&[40, 30, 50], 10, 5, 1000, i32::MAX);
    assert_eq!(l.first_visible, 0);
    assert_eq!(l.items.len(), 3);
    assert!(l.items.windows(2).all(|p| p[1].0.left > p[0].0.left));
    assert!(l.items.iter().all(|(c, k)| k.left == c.right && k.right > k.left));
}

#[test]
fn layout_too_narrow_drops_left() {
    let l = layout(&[50; 5], 10, 5, 150, i32::MAX);
    assert!(l.first_visible > 0);
    assert!(l.items.len() < 5);
    assert_eq!(l.first_visible + l.items.len(), 5);
    assert_eq!(l.hit(1), Hit::Overflow);
    // Even when nothing fits, the last crumb stays.
    assert_eq!(layout(&[500, 500], 10, 5, 10, i32::MAX).items.len(), 1);
}

#[test]
fn long_names_are_trimmed() {
    let width = |r: &RECT| r.right - r.left;
    // Ancestors get at most 100 of text (+ 2 * 5 padding); the current folder keeps its whole name when it fits.
    let l = layout(&[400, 30, 300], 10, 5, 1000, 100);
    assert_eq!(l.first_visible, 0);
    assert_eq!(
        l.items.iter().map(|(c, _)| width(c)).collect::<Vec<_>>(),
        [110, 40, 310]
    );
    // A current folder too long for the bar: the ancestor stays, the last crumb gets the rest and is cut.
    let l = layout(&[50, 2000], 10, 5, 500, 100);
    assert_eq!(
        l.first_visible, 0,
        "the ancestor fits beside 100 of the long name"
    );
    let (c, k) = l.items[1];
    assert_eq!((c.left, width(&c)), (75, 410));
    assert_eq!(k.right, 500, "the chevron ends at the edge");
    // A current folder that can show whole does, ancestors dropping for it.
    let l = layout(&[50, 50, 50, 300], 10, 5, 400, 100);
    assert_eq!((l.first_visible, width(&l.items[0].0)), (3, 310));
    // Less room: ancestors drop until the last crumb has its 100.
    let l = layout(&[50, 50, 2000], 10, 5, 200, 100);
    assert_eq!(l.first_visible, 2);
    assert_eq!((l.items[0].0.left, l.items[0].1.right), (20, 200));
    // Room for the ancestors once they are trimmed: none drops.
    let l = layout(&[400, 400, 60], 10, 5, 400, 100);
    assert_eq!(l.first_visible, 0);
    assert_eq!(l.items.last().map(|(_, k)| k.right <= 400), Some(true));
    // Nothing at all fits: the last crumb keeps at least its padding.
    let l = layout(&[500], 10, 5, 10, 100);
    assert_eq!((l.items.len(), width(&l.items[0].0)), (1, 10));
}

#[test]
fn hit_regions() {
    let l = layout(&[40, 30], 10, 5, 1000, i32::MAX);
    let (c0, k0) = l.items[0];
    assert_eq!(l.hit((c0.left + c0.right) / 2), Hit::Crumb(0));
    assert_eq!(l.hit(k0.left), Hit::Chevron(0));
    assert_eq!(l.hit(l.items[1].0.left + 1), Hit::Crumb(1));
    assert_eq!(l.hit(l.items[1].1.right + 50), Hit::Empty);
    assert_eq!(l.hit(-1), Hit::Empty);
}

#[test]
fn blend_ends() {
    assert_eq!(blend(0, 0xFFFFFF, 0.0), 0);
    assert_eq!(blend(0, 0xFFFFFF, 1.0), 0xFFFFFF);
}

fn pump() {
    unsafe {
        let mut msg = MSG::default();
        while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

#[test]
fn create_and_set_crumbs() {
    unsafe {
        let parent = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("STATIC"),
            windows::core::PCWSTR::null(),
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
        let bc = create(parent, 7).unwrap();
        let _ = MoveWindow(bc, 0, 0, 600, height(96), true);
        set_theme(bc, &Theme::light());
        set_crumbs(
            bc,
            &["Este equipo".to_string(), "C:".to_string(), "Users".to_string()],
        );
        set_icon(bc, None);
        let _ = UpdateWindow(bc);
        pump();
        assert_eq!(state(bc).unwrap().crumbs.len(), 3);
        let _ = DestroyWindow(parent);
        pump();
    }
}

thread_local! {
    static NOTES: std::cell::RefCell<Vec<(u32, usize)>> = const { std::cell::RefCell::new(Vec::new()) };
}

unsafe extern "system" fn rec_parent(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_NOTIFY {
        let nm = &*(lparam.0 as *const NmCrumb);
        NOTES.with(|n| n.borrow_mut().push((nm.hdr.code, nm.index)));
        return LRESULT(0);
    }
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

#[test]
fn step_skips_hidden_and_clamps() {
    // Crumbs 2..5 shown.
    assert_eq!(
        (
            step(3, 2, 3, VK_LEFT),
            step(2, 2, 3, VK_LEFT),
            step(4, 2, 3, VK_RIGHT)
        ),
        (2, 2, 4)
    );
    assert_eq!(
        (
            step(3, 2, 3, VK_HOME),
            step(3, 2, 3, VK_END),
            step(0, 2, 3, VK_RIGHT)
        ),
        (2, 4, 3)
    );
    assert_eq!(
        step(7, 2, 3, VK_LEFT),
        3,
        "a stale focus is pulled into the shown crumbs first"
    );
    assert_eq!(step(1, 0, 0, VK_RIGHT), 1, "nothing shown: nothing moves");
}

#[test]
fn keyboard_moves_and_navigates() {
    unsafe {
        let hinst = GetModuleHandleW(None).unwrap().into();
        let wc = WNDCLASSW {
            lpfnWndProc: Some(rec_parent),
            hInstance: hinst,
            lpszClassName: w!("RexCrumbsKeyParent"),
            ..Default::default()
        };
        RegisterClassW(&wc);
        let parent = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("RexCrumbsKeyParent"),
            windows::core::PCWSTR::null(),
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
        let bc = create(parent, 7).unwrap();
        let _ = MoveWindow(bc, 0, 0, 600, 32, false);
        set_crumbs(
            bc,
            &["This PC".to_string(), "C:".to_string(), "Users".to_string()],
        );
        state(bc).unwrap().layout = layout(&[40, 50, 60], 10, 8, 1000, i32::MAX);
        let key = |k: VIRTUAL_KEY| SendMessageW(bc, WM_KEYDOWN, Some(WPARAM(k.0 as usize)), None);
        let at = || state(bc).unwrap().focus;
        SendMessageW(bc, WM_SETFOCUS, None, None);
        assert_eq!(at(), 2, "the current folder");
        key(VK_LEFT);
        key(VK_LEFT);
        assert_eq!(at(), 0);
        key(VK_LEFT);
        assert_eq!(at(), 0, "no wrap");
        key(VK_RIGHT);
        assert_eq!(at(), 1);
        key(VK_HOME);
        assert_eq!(at(), 0);
        key(VK_END);
        key(VK_RIGHT);
        assert_eq!(at(), 2);
        key(VK_LEFT);
        NOTES.with(|n| n.borrow_mut().clear());
        key(VK_RETURN);
        key(VK_DOWN);
        key(VK_SPACE);
        // Alt+F4 and Alt+Space belong to the window (close, system menu): never a dropdown.
        SendMessageW(
            bc,
            WM_SYSKEYDOWN,
            Some(WPARAM(
                windows::Win32::UI::Input::KeyboardAndMouse::VK_F4.0 as usize,
            )),
            None,
        );
        SendMessageW(bc, WM_SYSKEYDOWN, Some(WPARAM(VK_SPACE.0 as usize)), None);
        // Alt+Down arrives as a system key.
        SendMessageW(bc, WM_SYSKEYDOWN, Some(WPARAM(VK_DOWN.0 as usize)), None);
        assert_eq!(
            NOTES.with(|n| n.borrow().clone()),
            [(CN_CRUMB, 1), (CN_DROPDOWN_KEY, 1), (CN_DROPDOWN_KEY, 1), (CN_DROPDOWN_KEY, 1)]
        );
        let click_x = state(bc).unwrap().origin + state(bc).unwrap().layout.items[1].0.left + 1;
        NOTES.with(|n| n.borrow_mut().clear());
        SendMessageW(
            bc,
            WM_LBUTTONDOWN,
            Some(WPARAM(1)),
            Some(LPARAM(click_x as isize | (5 << 16))),
        );
        assert_eq!(
            NOTES.with(|n| n.borrow().clone()),
            [(CN_CRUMB, 1)],
            "Enter sends what a click on that crumb sends"
        );
        // The context menu: a right click's message (the cursor places it) and the keyboard's (-1, -1 in the low 32 bits,
        // placed under the focused crumb).
        NOTES.with(|n| n.borrow_mut().clear());
        SendMessageW(
            bc,
            WM_CONTEXTMENU,
            Some(WPARAM(bc.0 as usize)),
            Some(LPARAM(100 | (50 << 16))),
        );
        SendMessageW(
            bc,
            WM_CONTEXTMENU,
            Some(WPARAM(bc.0 as usize)),
            Some(LPARAM(-1)),
        );
        SendMessageW(
            bc,
            WM_CONTEXTMENU,
            Some(WPARAM(bc.0 as usize)),
            Some(LPARAM(0xFFFF_FFFF)),
        );
        assert_eq!(
            NOTES.with(|n| n.borrow().clone()),
            [(CN_CONTEXT, 1), (CN_CONTEXT_KEY, 1), (CN_CONTEXT_KEY, 1)]
        );
        assert!(set_crumbs(bc, &["a".to_string()]));
        assert_eq!(at(), 0, "clamped when the crumbs shrink");
        // #116: Enter on a crumb went there with the keyboard on the crumbs: the focus is on the place reached.
        state(bc).unwrap().focus = 0;
        assert!(set_crumbs(bc, &["a".to_string(), "b".to_string()]));
        assert_eq!(at(), 1);
        assert!(
            !set_crumbs(bc, &["a".to_string(), "b".to_string()]),
            "the same crumbs again are no move"
        );
        NOTES.with(|n| n.borrow_mut().clear());
        // Crumbs hidden behind the "...": Left from the first shown crumb opens the overflow dropdown (index 0, as a click does).
        set_crumbs(bc, &["a".to_string(), "b".to_string(), "c".to_string()]);
        state(bc).unwrap().layout.first_visible = 1;
        state(bc).unwrap().focus = 1;
        key(VK_LEFT);
        assert_eq!(NOTES.with(|n| n.borrow().clone()), [(CN_DROPDOWN_KEY, 0)]);
        NOTES.with(|n| n.borrow_mut().clear());
        key(VK_ESCAPE);
        assert!(
            NOTES.with(|n| n.borrow().is_empty()),
            "Esc hands the focus back, notifying nothing"
        );
        let _ = DestroyWindow(parent);
    }
}

#[test]
fn accessible_crumbs() {
    use rexplorer_core::com::ComInit;

    use crate::acc_test::*;
    let _com = ComInit::sta();
    unsafe {
        let hinst = GetModuleHandleW(None).unwrap().into();
        let wc = WNDCLASSW {
            lpfnWndProc: Some(rec_parent),
            hInstance: hinst,
            lpszClassName: w!("RexCrumbsAccParent"),
            ..Default::default()
        };
        RegisterClassW(&wc);
        let parent = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("RexCrumbsAccParent"),
            windows::core::PCWSTR::null(),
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
        let bc = create(parent, 7).unwrap();
        let _ = MoveWindow(bc, 0, 0, 600, 32, false);
        let names = ["This PC".to_string(), "C:".to_string(), "Users".to_string()];
        set_crumbs(bc, &names);
        // Set before any pump: a paint would recompute the layout.
        state(bc).unwrap().layout = layout(&[40, 50, 60], 10, 8, 210, i32::MAX);
        state(bc).unwrap().origin = 30;
        let acc = object(bc);
        let k = kids(&acc);
        assert_eq!(
            k.iter().map(|k| k.name.as_str()).collect::<Vec<_>>(),
            ["This PC", "C:", "Users"]
        );
        assert!(k.iter().all(|k| k.role == ROLE_SYSTEM_PUSHBUTTON));
        assert_ne!(k[0].state & STATE_SYSTEM_INVISIBLE.0, 0);
        let c = state(bc).unwrap().layout.items[0].0;
        let r = screen(
            bc,
            RECT {
                left: 30 + c.left,
                top: 0,
                right: 30 + c.right,
                bottom: 32,
            },
        );
        assert_eq!(
            (
                k[1].rect.left,
                k[1].rect.top,
                k[1].rect.right,
                k[1].rect.bottom
            ),
            (r.left, r.top, r.right, r.bottom)
        );
        let r0 = root(&acc);
        assert_eq!(
            (r0.name.as_str(), r0.role),
            ("Address", ROLE_SYSTEM_TOOLBAR)
        );
        // A screen reader's "1 of 2": the crumb folded out of sight is not counted.
        let u = uia_kids(bc);
        assert_eq!(
            u.iter()
                .filter(|k| k.0 != "This PC")
                .map(|k| (k.0.as_str(), k.1, k.2))
                .collect::<Vec<_>>(),
            [("C:", 1, 2), ("Users", 2, 2)]
        );
        NOTES.with(|n| n.borrow_mut().clear());
        invoke(&acc, 3).unwrap();
        assert_eq!(NOTES.with(|n| n.borrow().clone()), [(CN_CRUMB, 2)]);
        let click_x = 30 + state(bc).unwrap().layout.items[1].0.left + 1;
        NOTES.with(|n| n.borrow_mut().clear());
        SendMessageW(
            bc,
            WM_LBUTTONDOWN,
            Some(WPARAM(1)),
            Some(LPARAM(click_x as isize | (5 << 16))),
        );
        assert_eq!(
            NOTES.with(|n| n.borrow().clone()),
            [(CN_CRUMB, 2)],
            "the same record as a click"
        );
        let tree = || {
            let mut t = access::Tree::default();
            acc_tree(bc, state(bc).unwrap(), &mut t);
            (t.focusable, t.focus)
        };
        assert_eq!(
            tree(),
            (true, None),
            "focusable, no focused crumb without the focus"
        );
        let hk = hook();
        SendMessageW(bc, WM_SETFOCUS, None, None);
        assert!(hk.take().contains(&(EVENT_OBJECT_FOCUS, bc, 3)));
        assert_eq!(tree(), (true, Some(2)));
        SendMessageW(bc, WM_KEYDOWN, Some(WPARAM(VK_LEFT.0 as usize)), None);
        assert!(hk.take().contains(&(EVENT_OBJECT_FOCUS, bc, 2)));
        SendMessageW(bc, WM_KILLFOCUS, None, None);
        assert_eq!(tree(), (true, None));
        set_crumbs(bc, &names);
        assert!(hk.take().contains(&(EVENT_OBJECT_REORDER, bc, 0)));
        drop(hk);
        let _ = DestroyWindow(parent);
        assert_eq!(
            acc.accChildCount().unwrap_err().code(),
            windows::Win32::Foundation::CO_E_OBJNOTCONNECTED
        );
    }
}

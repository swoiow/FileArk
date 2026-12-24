use super::*;

#[test]
fn hit_maps_x_to_button() {
    let (lefts, w) = edges(&[40; 3], &[None; 3], 8);
    assert_eq!((lefts.as_slice(), w), (&[0, 40, 80][..], 120));
    let widths = [40; 3];
    assert_eq!(hit(0, &lefts, &widths), Some(0));
    assert_eq!(hit(39, &lefts, &widths), Some(0));
    assert_eq!(hit(40, &lefts, &widths), Some(1));
    assert_eq!(hit(119, &lefts, &widths), Some(2));
    assert_eq!(hit(120, &lefts, &widths), None);
    assert_eq!(hit(-1, &lefts, &widths), None);
    // Mixed widths: a labelled button, a separator, a glyph button.
    let (lefts, w) = edges(&[90, 17, 36], &[None; 3], 8);
    assert_eq!((lefts.as_slice(), w), (&[0, 90, 107][..], 143));
    assert_eq!(hit(100, &lefts, &[90, 17, 36]), Some(1));
}

#[test]
fn groups_get_gaps_around_them() {
    // [Back Forward] Up: a gap after the segment only.
    let (lefts, w) = edges(&[36; 3], &[Some(0), Some(0), None], 8);
    assert_eq!((lefts.as_slice(), w), (&[0, 36, 80][..], 116));
    // [List Grid] Terminal Connect More.
    let (lefts, w) = edges(&[36; 5], &[Some(0), Some(0), None, None, None], 8);
    assert_eq!((lefts.as_slice(), w), (&[0, 36, 80, 116, 152][..], 188));
    // Two segments side by side are kept apart.
    assert_eq!(edges(&[36; 2], &[Some(0), Some(1)], 8).0, [0, 44]);
    assert_eq!(hit(40, &[0, 44], &[36, 36]), None, "the gap is no button");
}

#[test]
fn label_and_chevron_widen_a_button() {
    assert_eq!(labelled_width(0, false, 96), 36);
    assert_eq!(labelled_width(30, false, 96), 12 + 16 + 8 + 30 + 12);
    assert_eq!(labelled_width(30, true, 96), 12 + 16 + 8 + 30 + 16 + 12);
    assert_eq!(labelled_width(0, true, 192), 2 * (12 + 16 + 16 + 12));
}

#[test]
fn separators_spacer_labels_and_hooks() {
    unsafe {
        let parent = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("STATIC"),
            PCWSTR::null(),
            WS_OVERLAPPEDWINDOW,
            0,
            0,
            800,
            200,
            None,
            None,
            None,
            None,
        )
        .unwrap();
        let tb = create(
            parent,
            7,
            &[
                (0xE710, 1, "New"),
                SEPARATOR,
                (0xE8C6, 2, "Cut"),
                SPACER,
                (0xE7B3, 3, "Preview"),
            ],
        )
        .unwrap();
        let _ = MoveWindow(tb, 0, 0, 600, 32, false);
        let bw = button_width(GetDpiForWindow(tb));
        let before = width(tb);
        set_label(tb, 1, "New", true);
        assert!(
            width(tb) > before + bw / 2,
            "label and chevron add width: {before} -> {}",
            width(tb)
        );
        // The spacer pushes the last button to the right edge.
        let r = button_rect(tb, 3).unwrap();
        let mut tbr = RECT::default();
        let _ = GetWindowRect(tb, &mut tbr);
        assert_eq!(r.right, tbr.right);
        assert_eq!(SendMessageW(tb, TBM_STATE, Some(WPARAM(2)), None).0, 1);
        set_enabled(tb, 2, false);
        set_checked(tb, 3, true);
        assert_eq!(SendMessageW(tb, TBM_STATE, Some(WPARAM(2)), None).0, 0);
        assert_eq!(SendMessageW(tb, TBM_STATE, Some(WPARAM(3)), None).0, 3);
        assert_eq!(
            SendMessageW(tb, TBM_STATE, Some(WPARAM(0)), None).0,
            -1,
            "a separator is no button"
        );
        let cx = SendMessageW(tb, TBM_CENTER, Some(WPARAM(3)), None).0 as i32;
        assert_eq!(cx, (600 - bw + 600) / 2);
        DestroyWindow(parent).unwrap();
    }
}

#[test]
fn a_narrow_bar_drops_labels_from_the_end_and_keeps_every_button_in_view() {
    unsafe {
        let parent = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("STATIC"),
            PCWSTR::null(),
            WS_OVERLAPPEDWINDOW,
            0,
            0,
            800,
            200,
            None,
            None,
            None,
            None,
        )
        .unwrap();
        let tb = create(
            parent,
            7,
            &[
                (0xE710, 1, "New"),
                (0xE8CB, 2, "Sort"),
                (0xE712, 3, "More"),
                SPACER,
                (0xE7B3, 4, "Preview"),
            ],
        )
        .unwrap();
        for (cmd, label, menu) in
            [(1, "New", true), (2, "Sort by a long name", true), (4, "Preview", false)]
        {
            set_label(tb, cmd, label, menu);
        }
        let dpi = GetDpiForWindow(tb);
        let (bare, bare_menu) = (labelled_width(0, false, dpi), labelled_width(0, true, dpi));
        let wide = |cmd| button_rect(tb, cmd).map(|r| r.right - r.left).unwrap();
        let need = width(tb);
        let end = |w: i32| {
            let _ = MoveWindow(tb, 0, 0, w, 32, false);
            let mut bar = RECT::default();
            let _ = GetWindowRect(tb, &mut bar);
            (button_rect(tb, 4).unwrap().right, bar.right)
        };
        let (right, bar) = end(need);
        assert_eq!(right, bar);
        assert!(wide(4) > bare, "every label fits");
        let (right, bar) = end(need - 1);
        assert!(
            right <= bar && wide(4) > bare,
            "the labels move closer before any goes"
        );
        // The four labelled buttons each give up their wide padding first.
        let tight = need - 4 * 2 * (scale(12, dpi) - scale(8, dpi));
        let (right, bar) = end(tight - 1);
        assert!(
            right <= bar && wide(4) == bare && wide(2) > bare_menu,
            "then the last label goes first"
        );
        let least = 2 * bare_menu + 2 * bare;
        let (right, bar) = end(least);
        assert_eq!(
            (right, wide(1), wide(2)),
            (bar, bare_menu, bare_menu),
            "no label left, every button in view"
        );
        assert_eq!(
            width(tb),
            need,
            "the width asked for does not depend on the one there is"
        );
        DestroyWindow(parent).unwrap();
    }
}

#[test]
fn a_hidden_button_takes_no_room_and_nothing_reaches_it() {
    unsafe {
        let parent = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("STATIC"),
            PCWSTR::null(),
            WS_OVERLAPPEDWINDOW,
            0,
            0,
            800,
            200,
            None,
            None,
            None,
            None,
        )
        .unwrap();
        let tb = create(
            parent,
            7,
            &[(0xE710, 1, "New"), (0xE8C6, 2, "Options"), (0xE8C8, 3, "Copy")],
        )
        .unwrap();
        let _ = MoveWindow(tb, 0, 0, 600, 32, false);
        let bw = button_width(GetDpiForWindow(tb));
        assert_eq!(width(tb), 3 * bw);
        set_visible(tb, 2, false);
        assert_eq!(width(tb), 2 * bw, "its room is gone");
        assert_eq!(
            SendMessageW(tb, TBM_STATE, Some(WPARAM(2)), None).0,
            -1,
            "no state, no centre"
        );
        assert_eq!(SendMessageW(tb, TBM_CENTER, Some(WPARAM(2)), None).0, -1);
        assert_eq!(
            SendMessageW(tb, TBM_CENTER, Some(WPARAM(3)), None).0 as i32,
            bw + bw / 2,
            "the next one moved left"
        );
        let s = state(tb).unwrap();
        assert_eq!(
            (item_of(&s.buttons, 2), nth_button(&s.buttons, 1)),
            (1, Some(2)),
            "a reader counts the visible ones"
        );
        assert_eq!(focusable(&s.buttons), [true, false, true]);
        set_visible(tb, 2, true);
        assert_eq!(
            (
                width(tb),
                SendMessageW(tb, TBM_STATE, Some(WPARAM(2)), None).0
            ),
            (3 * bw, 1)
        );
        DestroyWindow(parent).unwrap();
    }
}

static LAST_CMD: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

static LAST_CONTEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

unsafe extern "system" fn parent_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_CONTEXTMENU {
        LAST_CONTEXT.store(wparam.0, std::sync::atomic::Ordering::SeqCst);
        return LRESULT(0);
    }
    if msg == WM_COMMAND {
        LAST_CMD.store(wparam.0, std::sync::atomic::Ordering::SeqCst);
        KEYED.set(Some(BY_KEY.get()));
        return LRESULT(0);
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

#[test]
fn click_sends_command_to_parent() {
    unsafe {
        let hinst = GetModuleHandleW(None).unwrap().into();
        let wc = WNDCLASSW {
            lpfnWndProc: Some(parent_proc),
            hInstance: hinst,
            lpszClassName: w!("FileboxToolbarTestParent"),
            ..Default::default()
        };
        RegisterClassW(&wc);
        let parent = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("FileboxToolbarTestParent"),
            PCWSTR::null(),
            WS_OVERLAPPEDWINDOW,
            0,
            0,
            400,
            200,
            None,
            None,
            Some(hinst),
            None,
        )
        .unwrap();
        let tb = create(parent, 7, &[(0xE72B, 11, "Back"), (0xE72A, 12, "Forward")]).unwrap();
        let _ = MoveWindow(tb, 0, 0, 200, 32, false);
        let bw = button_width(GetDpiForWindow(tb)) as isize;
        let at = LPARAM(bw + bw / 2 + (10 << 16));
        SendMessageW(tb, WM_LBUTTONDOWN, Some(WPARAM(1)), Some(at));
        SendMessageW(tb, WM_LBUTTONUP, Some(WPARAM(0)), Some(at));
        assert_eq!(LAST_CMD.load(std::sync::atomic::Ordering::SeqCst), 12);
        assert_eq!(
            KEYED.take(),
            Some(false),
            "a click's menu opens with nothing selected"
        );
        set_enabled(tb, 11, false);
        LAST_CMD.store(0, std::sync::atomic::Ordering::SeqCst);
        let first = LPARAM(bw / 2 + (10 << 16));
        SendMessageW(tb, WM_LBUTTONDOWN, Some(WPARAM(1)), Some(first));
        SendMessageW(tb, WM_LBUTTONUP, Some(WPARAM(0)), Some(first));
        assert_eq!(
            LAST_CMD.load(std::sync::atomic::Ordering::SeqCst),
            0,
            "disabled button must not fire"
        );
        DestroyWindow(parent).unwrap();
    }
}

#[test]
fn right_click_reaches_the_parent_as_a_context_menu() {
    unsafe {
        let hinst = GetModuleHandleW(None).unwrap().into();
        let wc = WNDCLASSW {
            lpfnWndProc: Some(parent_proc),
            hInstance: hinst,
            lpszClassName: w!("FileboxToolbarTestParent"),
            ..Default::default()
        };
        RegisterClassW(&wc);
        let parent = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("FileboxToolbarTestParent"),
            PCWSTR::null(),
            WS_OVERLAPPEDWINDOW,
            0,
            0,
            400,
            200,
            None,
            None,
            Some(hinst),
            None,
        )
        .unwrap();
        let tb = create(parent, 7, &[(0xE72B, 11, "Back"), (0xE72A, 12, "Forward")]).unwrap();
        let _ = MoveWindow(tb, 0, 0, 200, 32, false);
        let at = LPARAM(10 + (10 << 16));
        SendMessageW(tb, WM_RBUTTONDOWN, Some(WPARAM(2)), Some(at));
        SendMessageW(tb, WM_RBUTTONUP, Some(WPARAM(0)), Some(at));
        assert_eq!(
            LAST_CONTEXT.load(std::sync::atomic::Ordering::SeqCst),
            tb.0 as usize
        );
        DestroyWindow(parent).unwrap();
    }
}

thread_local! {
    /// Whether the last WM_COMMAND or WM_CONTEXTMENU a test parent got ran as `by_key`: its menu would select its
    /// first entry.
    static KEYED: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
    /// (message, wparam) of the WM_COMMAND and WM_CONTEXTMENU the hold test's parent got.
    static HOLD_NOTES: std::cell::RefCell<Vec<(u32, usize)>> = const { std::cell::RefCell::new(Vec::new()) };
}

unsafe extern "system" fn hold_parent(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_CONTEXTMENU || msg == WM_COMMAND {
        HOLD_NOTES.with(|n| n.borrow_mut().push((msg, wparam.0)));
        KEYED.set(Some(BY_KEY.get()));
        return LRESULT(0);
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

#[test]
fn press_and_hold_and_down_open_the_menu_instead_of_clicking() {
    let take = || HOLD_NOTES.with(|n| std::mem::take(&mut *n.borrow_mut()));
    unsafe {
        let hinst = GetModuleHandleW(None).unwrap().into();
        let wc = WNDCLASSW {
            lpfnWndProc: Some(hold_parent),
            hInstance: hinst,
            lpszClassName: w!("FileboxToolbarHoldParent"),
            ..Default::default()
        };
        RegisterClassW(&wc);
        let parent = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("FileboxToolbarHoldParent"),
            PCWSTR::null(),
            WS_OVERLAPPEDWINDOW,
            0,
            0,
            400,
            200,
            None,
            None,
            Some(hinst),
            None,
        )
        .unwrap();
        let tb = create(parent, 7, &[(0xE72B, 21, "Back"), (0xE72A, 22, "Up")]).unwrap();
        let _ = MoveWindow(tb, 0, 0, 200, 32, false);
        set_hold(tb, &[21]);
        let bw = button_width(GetDpiForWindow(tb)) as isize;
        let (first, second) = (
            LPARAM(bw / 2 + (10 << 16)),
            LPARAM(bw + bw / 2 + (10 << 16)),
        );
        let menu = (WM_CONTEXTMENU, tb.0 as usize);
        take();
        SendMessageW(tb, WM_LBUTTONDOWN, Some(WPARAM(1)), Some(first));
        SendMessageW(tb, WM_TIMER, Some(WPARAM(HOLD_TIMER)), None);
        SendMessageW(tb, WM_LBUTTONUP, Some(WPARAM(0)), Some(first));
        assert_eq!(take(), [menu], "held: the menu, no click");
        assert_eq!(KEYED.take(), Some(false));
        // A button without a hold menu ignores the timer and clicks.
        SendMessageW(tb, WM_LBUTTONDOWN, Some(WPARAM(1)), Some(second));
        SendMessageW(tb, WM_TIMER, Some(WPARAM(HOLD_TIMER)), None);
        SendMessageW(tb, WM_LBUTTONUP, Some(WPARAM(0)), Some(second));
        assert_eq!(take(), [(WM_COMMAND, 22)]);
        // Down on the focused hold button opens the same menu.
        SendMessageW(tb, WM_SETFOCUS, None, None);
        SendMessageW(tb, WM_KEYDOWN, Some(WPARAM(VK_DOWN.0 as usize)), None);
        assert_eq!(take(), [menu]);
        assert_eq!(
            KEYED.take(),
            Some(true),
            "Down: the history menu selects its first entry"
        );
        assert!(!take_by_key(), "cleared once the press is handled");
        DestroyWindow(parent).unwrap();
    }
}

#[test]
fn create_enable_and_rect() {
    unsafe {
        let parent = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("STATIC"),
            PCWSTR::null(),
            WS_OVERLAPPEDWINDOW,
            0,
            0,
            400,
            200,
            None,
            None,
            None,
            None,
        )
        .unwrap();
        let tb = create(parent, 7, &[(0xE72B, 1, "Back"), (0xE72A, 2, "Forward")]).unwrap();
        let _ = MoveWindow(tb, 0, 0, 200, 32, false);
        let bw = button_width(GetDpiForWindow(tb));
        assert_eq!(width(tb), 2 * bw);
        set_enabled(tb, 2, false);
        assert!(!state(tb).unwrap().buttons[1].enabled);
        set_group(tb, &[1, 2]);
        set_checked(tb, 1, true);
        assert!(state(tb).unwrap().buttons[0].checked);
        assert_eq!(width(tb), 2 * bw, "a group alone adds no gap");
        set_theme(tb, &Theme::dark());
        let r = button_rect(tb, 2).unwrap();
        assert_eq!(r.right - r.left, bw);
        assert!(button_rect(tb, 9).is_none());
        DestroyWindow(parent).unwrap();
    }
}

static ACC_CMD: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

unsafe extern "system" fn acc_parent_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_COMMAND {
        ACC_CMD.store(wparam.0, std::sync::atomic::Ordering::SeqCst);
        KEYED.set(Some(BY_KEY.get()));
        return LRESULT(0);
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

#[test]
fn accessible_buttons() {
    use std::sync::atomic::Ordering::SeqCst;

    use fm_core::com::ComInit;
    use windows::Win32::Foundation::{CO_E_OBJNOTCONNECTED, DISP_E_MEMBERNOTFOUND};

    use crate::acc_test::*;
    let _com = ComInit::sta();
    unsafe {
        let hinst = GetModuleHandleW(None).unwrap().into();
        let wc = WNDCLASSW {
            lpfnWndProc: Some(acc_parent_proc),
            hInstance: hinst,
            lpszClassName: w!("FileboxToolbarAccParent"),
            ..Default::default()
        };
        RegisterClassW(&wc);
        let parent = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("FileboxToolbarAccParent"),
            PCWSTR::null(),
            WS_OVERLAPPEDWINDOW,
            0,
            0,
            800,
            200,
            None,
            None,
            Some(hinst),
            None,
        )
        .unwrap();
        let tb = create(
            parent,
            7,
            &[
                (0xE72B, 11, "Back (Alt+Left)"),
                SEPARATOR,
                (0xE72A, 12, "Forward"),
                SPACER,
                (0xE7B3, 13, "Preview"),
            ],
        )
        .unwrap();
        let _ = MoveWindow(tb, 0, 0, 600, 32, false);
        let _ = SetWindowTextW(tb, w!("Navigation"));
        set_label(tb, 13, "Preview", true);
        let acc = object(tb);
        let k = kids(&acc);
        // The tooltip's key hint is the item's shortcut, not part of its name.
        assert_eq!(
            k.iter().map(|k| k.name.as_str()).collect::<Vec<_>>(),
            ["Back", "Forward", "Preview"]
        );
        let v = |n: i32| windows::Win32::System::Variant::VARIANT::from(n);
        assert_eq!(
            acc.get_accKeyboardShortcut(&v(1)).unwrap().display().to_string(),
            "Alt+Left"
        );
        assert_eq!(
            acc.get_accKeyboardShortcut(&v(2)).unwrap_err().code(),
            DISP_E_MEMBERNOTFOUND
        );
        assert_eq!(
            k.iter().map(|k| k.role).collect::<Vec<_>>(),
            [ROLE_SYSTEM_PUSHBUTTON, ROLE_SYSTEM_PUSHBUTTON, ROLE_SYSTEM_BUTTONMENU]
        );
        assert_ne!(k[2].state & STATE_SYSTEM_HASPOPUP, 0);
        // A menu button counts among the buttons: "3 of 3".
        assert_eq!(
            uia_kids(tb).iter().map(|k| (k.0.as_str(), k.1, k.2)).collect::<Vec<_>>(),
            [("Back", 1, 3), ("Forward", 2, 3), ("Preview", 3, 3)]
        );
        let r = button_rect(tb, 13).unwrap();
        assert_eq!(
            (
                k[2].rect.left,
                k[2].rect.top,
                k[2].rect.right,
                k[2].rect.bottom
            ),
            (r.left, r.top, r.right, r.bottom)
        );
        set_checked(tb, 11, true);
        assert_ne!(kid(&acc, 1).state & STATE_SYSTEM_CHECKED, 0);
        set_enabled(tb, 12, false);
        assert_ne!(kid(&acc, 2).state & STATE_SYSTEM_UNAVAILABLE.0, 0);
        let r0 = root(&acc);
        assert_eq!(r0.name, "Navigation");
        assert_eq!(r0.role, ROLE_SYSTEM_TOOLBAR);
        ACC_CMD.store(0, SeqCst);
        invoke(&acc, 1).unwrap();
        assert_eq!(ACC_CMD.load(SeqCst), 11, "the same command a click sends");
        assert_eq!(
            KEYED.take(),
            Some(true),
            "a screen reader's default action opens a menu as a key does"
        );
        ACC_CMD.store(0, SeqCst);
        assert_eq!(invoke(&acc, 2).unwrap_err().code(), DISP_E_MEMBERNOTFOUND);
        assert_eq!(ACC_CMD.load(SeqCst), 0);
        let hk = hook();
        set_enabled(tb, 12, true);
        assert!(hk.take().contains(&(EVENT_OBJECT_STATECHANGE, tb, 2)));
        drop(hk);
        DestroyWindow(parent).unwrap();
        assert_eq!(
            acc.accChildCount().unwrap_err().code(),
            CO_E_OBJNOTCONNECTED
        );
    }
}

#[test]
fn step_focus_skips_unfocusable_and_never_wraps() {
    // [Back off] [sep] [Fwd] [Up] [spacer] [Menu]
    let ok = [false, false, true, true, false, true];
    assert_eq!(step_focus(&ok, 2, VK_LEFT), 2, "nothing before the first");
    assert_eq!(step_focus(&ok, 2, VK_RIGHT), 3);
    assert_eq!(step_focus(&ok, 3, VK_RIGHT), 5, "the spacer is skipped");
    assert_eq!(step_focus(&ok, 5, VK_RIGHT), 5, "no wrap");
    assert_eq!(step_focus(&ok, 5, VK_LEFT), 3);
    assert_eq!(
        (step_focus(&ok, 3, VK_HOME), step_focus(&ok, 3, VK_END)),
        (2, 5)
    );
    assert_eq!(step_focus(&[false; 3], 1, VK_END), 1, "nothing focusable");
    assert_eq!(step_focus(&ok, 3, VK_UP), 3);
}

static KEY_CMD: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

unsafe extern "system" fn key_parent_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_COMMAND {
        KEY_CMD.store(wparam.0, std::sync::atomic::Ordering::SeqCst);
        KEYED.set(Some(BY_KEY.get()));
        return LRESULT(0);
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

#[test]
fn keyboard_moves_presses_and_announces_focus() {
    use std::sync::atomic::Ordering::SeqCst;

    use fm_core::com::ComInit;

    use crate::acc_test::*;
    let _com = ComInit::sta();
    unsafe {
        let hinst = GetModuleHandleW(None).unwrap().into();
        let wc = WNDCLASSW {
            lpfnWndProc: Some(key_parent_proc),
            hInstance: hinst,
            lpszClassName: w!("FileboxToolbarKeyParent"),
            ..Default::default()
        };
        RegisterClassW(&wc);
        let parent = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("FileboxToolbarKeyParent"),
            PCWSTR::null(),
            WS_OVERLAPPEDWINDOW,
            0,
            0,
            800,
            200,
            None,
            None,
            Some(hinst),
            None,
        )
        .unwrap();
        let tb = create(
            parent,
            7,
            &[(1, 11, "Back"), SEPARATOR, (2, 12, "Forward"), (3, 13, "Sort")],
        )
        .unwrap();
        let _ = MoveWindow(tb, 0, 0, 600, 32, false);
        set_label(tb, 13, "Sort", true);
        set_enabled(tb, 11, false);
        let key =
            |k: VIRTUAL_KEY, msg: u32| SendMessageW(tb, msg, Some(WPARAM(k.0 as usize)), None);
        let at = || state(tb).unwrap().focus;
        let hk = hook();
        SendMessageW(tb, WM_SETFOCUS, None, None);
        assert_eq!(at(), 2, "the first enabled button, not the disabled Back");
        assert!(hk.take().contains(&(EVENT_OBJECT_FOCUS, tb, 2)));
        assert_eq!(object(tb).accChildCount().unwrap(), 3);
        key(VK_RIGHT, WM_KEYDOWN);
        assert_eq!(at(), 3);
        assert!(hk.take().contains(&(EVENT_OBJECT_FOCUS, tb, 3)));
        key(VK_LEFT, WM_KEYDOWN);
        assert_eq!(at(), 2);
        KEY_CMD.store(0, SeqCst);
        key(VK_DOWN, WM_KEYDOWN);
        key(VK_DOWN, WM_SYSKEYDOWN);
        assert_eq!(KEY_CMD.load(SeqCst), 0, "Down opens dropdown buttons only");
        key(VK_RETURN, WM_KEYDOWN);
        assert_eq!(KEY_CMD.load(SeqCst), 12);
        assert_eq!(KEYED.take(), Some(true));
        KEY_CMD.store(0, SeqCst);
        set_menu(tb, 12);
        key(VK_DOWN, WM_KEYDOWN);
        assert_eq!(
            KEY_CMD.load(SeqCst),
            12,
            "Down opens a menu button without a chevron (More)"
        );
        assert_eq!(KEYED.take(), Some(true));
        key(VK_END, WM_KEYDOWN);
        KEY_CMD.store(0, SeqCst);
        key(VK_SPACE, WM_KEYDOWN);
        assert_eq!(KEY_CMD.load(SeqCst), 13);
        assert_eq!(KEYED.take(), Some(true));
        KEY_CMD.store(0, SeqCst);
        key(VK_DOWN, WM_SYSKEYDOWN);
        assert_eq!(KEY_CMD.load(SeqCst), 13, "Alt+Down opens the dropdown");
        assert_eq!(KEYED.take(), Some(true));
        assert!(!take_by_key(), "cleared once the press is handled");
        KEY_CMD.store(0, SeqCst);
        key(VK_ESCAPE, WM_KEYDOWN);
        assert_eq!(KEY_CMD.load(SeqCst), 0, "Esc presses nothing");
        SendMessageW(tb, WM_KILLFOCUS, None, None);
        assert!(!state(tb).unwrap().focused);
        drop(hk);
        DestroyWindow(parent).unwrap();
    }
}

#[test]
fn nth_button_skips_separators_and_spacer() {
    let b = |glyph, cmd| Button {
        glyph,
        cmd,
        tip: vec![0],
        enabled: true,
        checked: false,
        group: None,
        label: vec![],
        dropdown: false,
        menu: false,
        hold: false,
        hidden: false,
        projected: cmd != 0,
    };
    let v = [b(1, 11), b(0, 0), b(2, 12), b(1, 0), b(3, 13)];
    assert_eq!(
        [0, 1, 2, 3].map(|k| nth_button(&v, k)),
        [Some(0), Some(2), Some(4), None]
    );
}

#[test]
fn grouped_controls_have_neutral_chrome_and_checked_precedence() {
    for t in [Theme::light(), Theme::dark()] {
        let normal = button_fill(&t, true, false, true, false, false);
        assert_eq!(normal, None);
        let checked = button_fill(&t, true, true, true, false, false);
        assert_eq!(checked, Some(theme::hover_on(&t, t.background)));
        assert_ne!(checked, Some(t.selection));
        assert_eq!(checked_marker(&t, true), t.text);
        for pressed in [false, true] {
            assert_eq!(button_fill(&t, true, true, true, pressed, true), checked);
        }
        assert_eq!(button_fill(&t, true, false, false, false, true), None);
        assert_eq!(
            button_fill(&t, false, true, true, false, false),
            Some(t.selection)
        );
        let hover = button_fill(&t, true, false, true, false, true);
        assert_eq!(hover, Some(theme::hover_on(&t, t.background)));
    }
}

#[test]
fn grouped_controls_keep_system_high_contrast_selection() {
    let mut t = Theme::dark();
    let highlight_text = 0x00_00_FF;
    t.contrast = Some(fm_core::settings::Contrast {
        highlight_text,
        hot: 0,
        gray: 0,
        button_face: 0,
        button_text: 0,
    });
    assert_eq!(
        button_fill(&t, true, true, true, false, true),
        Some(t.selection)
    );
    assert_eq!(checked_marker(&t, true), highlight_text);
    assert_eq!(
        button_fill(&t, true, false, true, true, true),
        Some(t.selection)
    );
}

#[test]
fn overflow_projects_live_commands_into_more_and_reflows_focus() {
    use crate::acc_test::*;
    let _com = fm_core::com::ComInit::sta();
    unsafe {
        let parent = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("STATIC"),
            PCWSTR::null(),
            WS_OVERLAPPEDWINDOW,
            0,
            0,
            800,
            200,
            None,
            None,
            None,
            None,
        )
        .unwrap();
        let bar = create(
            parent,
            7,
            &[
                (0xE710, 1, "New"),
                SEPARATOR,
                (0xE8C6, 2, "Copy (Ctrl+C)"),
                (0xE8CB, 3, "Sort"),
                SEPARATOR,
                (0xE712, 4, "More"),
                SPACER,
                (0xE7B3, 5, "Preview"),
            ],
        )
        .unwrap();
        set_label(bar, 3, "Sort", true);
        set_menu(bar, 4);
        set_overflow(bar, 4, &[2, 3, 5, 1]);
        let dip = GetDpiForWindow(bar);
        let bw = button_width(dip);
        let _ = MoveWindow(bar, 0, 0, 600 * dip as i32 / 96, 32, false);
        assert!(overflow_entries(bar).is_empty());
        let acc = object(bar);
        assert_eq!(acc.accChildCount().unwrap(), 5);
        set_checked(bar, 2, true);
        set_enabled(bar, 3, false);
        let _ = SendMessageW(bar, WM_SETFOCUS, None, None);
        let _ = SendMessageW(bar, WM_KEYDOWN, Some(WPARAM(VK_RIGHT.0 as usize)), None);
        {
            let s = state(bar).unwrap();
            assert_eq!(s.buttons[s.focus].cmd, 2);
        }
        let _ = MoveWindow(bar, 0, 0, 2 * bw + scale(17, dip), 32, false);
        // Both Copy and Sort are still business commands but have no hit or
        // accessible rectangle. Their checked/disabled state survives in More.
        let hidden = overflow_entries(bar);
        assert_eq!(
            hidden.iter().filter(|b| b.cmd != 0).map(|b| b.cmd).collect::<Vec<_>>(),
            [2, 3, 5]
        );
        assert!(hidden[0].checked && hidden[0].enabled);
        assert_eq!(hidden[0].text, "Copy\tCtrl+C");
        assert!(!hidden[1].enabled);
        assert_eq!(hidden[1].text, "Sort...");
        assert_eq!(SendMessageW(bar, TBM_STATE, Some(WPARAM(2)), None).0, 3);
        assert_eq!(SendMessageW(bar, TBM_CENTER, Some(WPARAM(2)), None).0, -1);
        assert!(button_rect(bar, 2).is_none());
        assert_eq!(
            kids(&acc).iter().map(|k| k.name.as_str()).collect::<Vec<_>>(),
            ["New", "More"]
        );
        let s = state(bar).unwrap();
        assert_eq!(
            s.buttons[s.focus].cmd, 4,
            "focus moves to the reachable More button"
        );
        assert_eq!(focusable(&s.buttons).iter().filter(|&&b| b).count(), 2);
        set_visible(bar, 3, false);
        assert!(overflow_entries(bar).iter().all(|b| b.cmd != 3));
        assert!(!command_enabled(bar, 3));
        set_enabled(bar, 3, true);
        set_visible(bar, 3, true);
        assert!(overflow_entries(bar).iter().any(|b| b.cmd == 3 && b.enabled));
        let _ = MoveWindow(bar, 0, 0, 600 * dip as i32 / 96, 32, false);
        assert!(overflow_entries(bar).is_empty());
        assert_eq!(acc.accChildCount().unwrap(), 5);
        assert_eq!(SendMessageW(bar, TBM_STATE, Some(WPARAM(2)), None).0, 3);
        DestroyWindow(parent).unwrap();
    }
}

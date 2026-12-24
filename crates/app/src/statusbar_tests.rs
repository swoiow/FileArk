use windows::core::PCWSTR;

use super::*;

// A test surface with a specified physical band, not a made-up runtime client.
fn height(dpi: u32) -> i32 {
    let s = crate::layout::spacing(800, 13.0, 18, crate::layout::Density::Balanced);
    crate::layout::chrome(600, &s).status * dpi as i32 / 96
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
fn sizes() {
    let t = [
        (0, "0 B"),
        (999, "999 B"),
        (1024, "1.0 KB"),
        (1536 * 1024, "1.5 MB"),
        ((2.3 * 1024.0 * 1024.0 * 1024.0) as u64, "2.3 GB"),
        ((1.1 * 1024f64.powi(4)) as u64, "1.1 TB"),
    ];
    for (b, s) in t {
        assert_eq!(format_size(b), s);
    }
}

#[test]
fn summaries() {
    assert_eq!(summary(0, 0, 0, None), "0 items");
    assert_eq!(summary(1, 0, 0, None), "1 item");
    assert_eq!(summary(12, 0, 0, None), "12 items");
    assert_eq!(summary(12, 0, 3, None), "12 items, 3 selected");
    assert_eq!(
        summary(12, 0, 3, Some(4_718_592)),
        "12 items, 3 selected, 4.5 MB"
    );
    assert_eq!(
        summary(4, 8, 1, None),
        "4 of 12 items, 1 selected",
        "a filter holds eight back"
    );
}

#[test]
fn summary_comma_is_translated() {
    use fm_core::i18n::{AR, ES, Table};
    let comma = |t: Option<&str>| Table::new(t).get("status.comma").to_string();
    assert_eq!(
        (comma(None), comma(Some(ES)), comma(Some(AR))),
        (",".into(), ",".into(), "\u{60C}".into())
    );
}

#[test]
fn window_roundtrip() {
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
        assert_eq!(height(96), 26);
        assert_eq!(height(192), 52);
        set_theme(sb, &Theme::dark());
        set_text(sb, "3 items", "Details");
        set_text(sb, "3 items", "Details");
        let _ = MoveWindow(sb, 0, 0, 400, height(96), true);
        let _ = UpdateWindow(sb);
        pump();
        assert_eq!((*state(sb)).left, "3 items");
        let mut buf = [0u16; 16];
        let n = GetWindowTextW(sb, &mut buf) as usize;
        assert_eq!(
            String::from_utf16_lossy(&buf[..n]),
            "3 items",
            "the window text carries the left text"
        );
        let _ = DestroyWindow(parent);
        pump();
    }
}

static LAST_COMMAND: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

unsafe extern "system" fn record_command(
    h: HWND,
    msg: u32,
    w: WPARAM,
    l: LPARAM,
    _id: usize,
    _data: usize,
) -> LRESULT {
    if msg == WM_COMMAND {
        LAST_COMMAND.store(w.0, std::sync::atomic::Ordering::SeqCst);
        return LRESULT(0);
    }
    windows::Win32::UI::Shell::DefSubclassProc(h, msg, w, l)
}

#[test]
fn view_buttons_stay_clear_of_the_texts_run_their_view_and_are_accessible() {
    use std::sync::atomic::Ordering;

    use fm_core::com::ComInit;
    use windows::Win32::System::Variant::VARIANT;
    use windows::Win32::UI::Accessibility::IAccessible;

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
        let _ = windows::Win32::UI::Shell::SetWindowSubclass(parent, Some(record_command), 1, 0);
        let sb = create(parent, 9).unwrap();
        let dpi = GetDpiForWindow(sb).max(96);
        // At 320 px wide the bar is crowded: the texts end before the first button, whatever they hold.
        for width in [320, 480, 1200] {
            let _ = MoveWindow(sb, 0, 0, width, height(dpi), true);
            set_text(
                sb,
                "12 items, 3 selected, 4.5 MB",
                "default  \u{b7}  Filebox 1.0.0 is out",
            );
            set_view_buttons(sb, true, Some(0));
            let st = &*state(sb);
            let (l, r) = window_text_rects(sb, st);
            let [b0, b1] = button_rects(width, height(dpi), dpi);
            assert!(
                l.right <= r.left && l.right - l.left > 60,
                "left text {l:?} right text {r:?}"
            );
            assert!(
                l.right <= b0.left && r.right <= b0.left,
                "{width}: texts {l:?} {r:?} clear of the buttons {b0:?}"
            );
            assert!(b0.right <= b1.left && b1.right < width, "{b0:?} {b1:?}");
        }
        let _ = MoveWindow(sb, 0, 0, 400, height(dpi), true);
        set_view_buttons(sb, true, Some(1));
        let [_, b1] = button_rects(400, height(dpi), dpi);
        let (cx, cy) = ((b1.left + b1.right) / 2, (b1.top + b1.bottom) / 2);
        assert_eq!(button_at(sb, &*state(sb), cx, cy), Some(1));
        assert_eq!(button_at(sb, &*state(sb), 5, cy), None);
        SendMessageW(
            sb,
            WM_LBUTTONUP,
            None,
            Some(LPARAM(((cy << 16) | cx) as isize)),
        );
        assert_eq!(
            LAST_COMMAND.swap(0, Ordering::SeqCst),
            (crate::CMD_VIEW1 + 1) as usize,
            "Large icons runs its command"
        );

        let acc = object(sb);
        let k = kids(&acc);
        assert_eq!(k.len(), 4, "the two texts, then the two buttons");
        assert_eq!(
            (k[2].name.as_str(), k[3].name.as_str()),
            (tr("menu.view.details"), tr("menu.view.large"))
        );
        assert!(k[2..].iter().all(|b| b.role == ROLE_SYSTEM_PUSHBUTTON));
        assert_eq!(
            (
                k[2].state & STATE_SYSTEM_PRESSED.0,
                k[3].state & STATE_SYSTEM_PRESSED.0
            ),
            (0, STATE_SYSTEM_PRESSED.0),
            "the view in force is pressed"
        );
        let press_details = |acc: &IAccessible| acc.accDoDefaultAction(&VARIANT::from(3)).unwrap();
        press_details(&acc);
        pump();
        assert_eq!(
            LAST_COMMAND.swap(0, Ordering::SeqCst),
            crate::CMD_VIEW1 as usize,
            "a screen reader presses Details"
        );
        // Column/split mode uses exactly the same two hit targets, but
        // opens the actual Sort/View menus and keeps their screen anchors.
        set_menu_buttons(sb, true);
        let k = kids(&acc);
        assert_eq!(k.len(), 4);
        assert_eq!(
            (k[2].name.as_str(), k[3].name.as_str()),
            (tr("tb.sort"), tr("tb.view"))
        );
        assert!(k[2..].iter().all(|b| b.role == ROLE_SYSTEM_BUTTONMENU));
        assert_eq!(k[2].state & STATE_SYSTEM_PRESSED.0, 0);
        assert_eq!(k[3].state & STATE_SYSTEM_PRESSED.0, 0);
        let [b0, b1] = button_rects(400, height(dpi), dpi);
        let (cx, cy) = ((b1.left + b1.right) / 2, (b1.top + b1.bottom) / 2);
        let screen_b1 = screen(sb, b1);
        assert_eq!(
            menu_anchor(sb, crate::CMD_VIEW_MENU),
            Some((crate::rtl::menu_x(&screen_b1), screen_b1.top))
        );
        SendMessageW(
            sb,
            WM_LBUTTONUP,
            None,
            Some(LPARAM(((cy << 16) | cx) as isize)),
        );
        assert_eq!(
            LAST_COMMAND.swap(0, Ordering::SeqCst),
            crate::CMD_VIEW_MENU as usize
        );
        press_details(&acc);
        pump();
        assert_eq!(
            LAST_COMMAND.swap(0, Ordering::SeqCst),
            crate::CMD_SORT as usize
        );

        // An action accepted while Sort was enabled is posted, not sent.
        // If the mode disables Sort before the queue drains, its handler
        // must refuse the stale invocation too.
        press_details(&acc);
        set_menu_buttons(sb, false);
        let k = kids(&acc);
        assert_ne!(k[2].state & STATE_SYSTEM_UNAVAILABLE.0, 0);
        assert!(menu_anchor(sb, crate::CMD_SORT).is_none());
        let disabled_x = (b0.left + b0.right) / 2;
        assert_eq!(button_at(sb, &*state(sb), disabled_x, cy), None);
        pump();
        assert_eq!(
            LAST_COMMAND.swap(0, Ordering::SeqCst),
            0,
            "a queued action cannot run after Sort becomes unavailable"
        );
        // IAccessible rejects unavailable items synchronously; unlike an
        // enabled action this returns DISP_E_MEMBERNOTFOUND and posts nothing.
        assert_eq!(
            acc.accDoDefaultAction(&VARIANT::from(3)).unwrap_err().code(),
            windows::Win32::Foundation::DISP_E_MEMBERNOTFOUND
        );
        SendMessageW(
            sb,
            WM_LBUTTONUP,
            None,
            Some(LPARAM(((cy << 16) | disabled_x) as isize)),
        );
        pump();
        assert_eq!(
            LAST_COMMAND.swap(0, Ordering::SeqCst),
            0,
            "neither accessibility nor mouse can invoke disabled Sort"
        );

        // A queued action or mouse hit cannot survive the layout hiding a
        // too-short status band. Restoring its height restores the same targets.
        set_menu_buttons(sb, true);
        press_details(&acc);
        let _ = MoveWindow(sb, 0, 0, 400, 0, true);
        assert_eq!(button_rects(400, 0, dpi), [RECT::default(); 2]);
        assert!(menu_anchor(sb, crate::CMD_SORT).is_none());
        assert_eq!(button_at(sb, &*state(sb), cx, 0), None);
        pump();
        assert_eq!(LAST_COMMAND.swap(0, Ordering::SeqCst), 0);
        assert_eq!(
            acc.accDoDefaultAction(&VARIANT::from(3)).unwrap_err().code(),
            windows::Win32::Foundation::DISP_E_MEMBERNOTFOUND
        );
        let _ = MoveWindow(sb, 0, 0, 400, height(dpi), true);

        set_view_buttons(sb, true, Some(0));
        assert_eq!(kids(&acc)[2].name, tr("menu.view.details"));
        assert_eq!(menu_anchor(sb, crate::CMD_VIEW_MENU), None);
        set_view_buttons(sb, false, None);
        assert_eq!(kids(&acc).len(), 2, "no buttons on Home");
        assert_eq!(button_at(sb, &*state(sb), cx, cy), None);
        let _ = DestroyWindow(parent);
        pump();
    }
}

#[test]
fn accessible_status_text() {
    use fm_core::com::ComInit;
    use windows::Win32::UI::Accessibility::*;
    use windows::Win32::UI::Controls::STATE_SYSTEM_INVISIBLE;
    use windows::Win32::UI::WindowsAndMessaging::{EVENT_OBJECT_NAMECHANGE, STATE_SYSTEM_READONLY};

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
        let sb = create(parent, 8).unwrap();
        let _ = MoveWindow(sb, 0, 0, 400, height(96), true);
        set_text(sb, "3 items", "Details");
        let acc = object(sb);
        let r = root(&acc);
        assert_eq!(r.name, "3 items");
        assert_eq!(r.role, ROLE_SYSTEM_STATUSBAR);
        let k = kids(&acc);
        assert_eq!(
            [k[0].name.as_str(), k[1].name.as_str()],
            ["3 items", "Details"]
        );
        assert!(
            k.iter()
                .all(|k| k.role == ROLE_SYSTEM_STATICTEXT && k.state & STATE_SYSTEM_READONLY != 0)
        );
        assert!(
            acc.get_accDefaultAction(&windows::Win32::System::Variant::VARIANT::from(1))
                .is_err()
        );
        let dpi = GetDpiForWindow(sb).max(96);
        let want = screen(
            sb,
            RECT {
                left: 0,
                top: 0,
                right: 400 - scale(PAD, dpi),
                bottom: 0,
            },
        )
        .right;
        assert_eq!(k[1].rect.right, want);
        let hk = hook();
        set_text(sb, "4 items", "Details");
        let ev = hk.take();
        assert!(ev.contains(&(EVENT_OBJECT_NAMECHANGE, sb, 1)), "{ev:?}");
        assert!(ev.contains(&(EVENT_OBJECT_NAMECHANGE, sb, 0)), "{ev:?}");
        assert!(
            !ev.contains(&(EVENT_OBJECT_NAMECHANGE, sb, 2)),
            "right text did not change: {ev:?}"
        );
        set_text(sb, "4 items", "Other");
        assert!(hk.take().contains(&(EVENT_OBJECT_NAMECHANGE, sb, 2)));
        set_text(sb, "", "Details");
        assert_ne!(kid(&acc, 1).state & STATE_SYSTEM_INVISIBLE.0, 0);
        assert_eq!(root(&acc).name, "Status bar", "never an empty name");
        drop(hk);
        let _ = DestroyWindow(parent);
        pump();
        assert_eq!(
            acc.accChildCount().unwrap_err().code(),
            windows::Win32::Foundation::CO_E_OBJNOTCONNECTED
        );
    }
}

use super::*;

fn c(t: &str) -> Candidate {
    Candidate {
        text: t.into(),
        target: format!("C:\\{t}"),
    }
}

#[test]
fn a_row_never_shows_or_reads_out_an_ftp_password() {
    let row = Candidate {
        text: "docs".into(),
        target: "ftp://bob:hunter2@host.test/docs/".into(),
    };
    assert_eq!(detail(&row).as_deref(), Some("ftp://bob@host.test/docs/"));
    assert_eq!(
        row.target, "ftp://bob:hunter2@host.test/docs/",
        "the place it opens keeps its address"
    );
    assert_eq!(detail(&c("x")).as_deref(), Some("C:\\x"));
}

#[test]
fn model_ranks_clamps_and_picks() {
    let mut m = Model::new(vec![c("Documents"), c("Downloads"), c("Desktop")]);
    assert_eq!(m.results(), [0, 1, 2]); // empty query keeps given order
    m.set_query("dow");
    assert_eq!(m.results()[0], 1);
    assert_eq!(m.pick(), Some("C:\\Downloads"));
    m.set_query("d");
    m.move_sel(-5);
    assert_eq!(m.selected(), 0);
    m.move_sel(99);
    assert_eq!(m.selected(), m.results().len() - 1);
    assert_eq!(m.pick(), Some(&*m.cands[m.results()[m.selected()]].target));
    m.set_query("zzz");
    assert!(m.results().is_empty() && m.pick().is_none());
    let many = (0..30).map(|i| c(&format!("f{i}"))).collect();
    let mut m = Model::new(many);
    assert_eq!(m.results().len(), 10);
    // A screen with room for three rows: three now, and three after typing.
    m.move_sel(9);
    m.limit(3);
    assert_eq!(
        (m.results().len(), m.selected()),
        (3, 2),
        "the selection stays on a shown row"
    );
    m.set_query("");
    assert_eq!(m.results().len(), 3);
    m.limit(0);
    assert_eq!(m.results().len(), 1, "never none");
    // 96 DPI: the edit area is 48 px, a row 32, the bottom gap 6.
    assert_eq!(
        [(0, 48 + 6 + 320), (0, 48 + 6 + 100), (500, 520), (900, 800)]
            .map(|(y, bottom)| rows_that_fit(y, bottom, 96)),
        [10, 3, 0, 0]
    );
}

#[test]
fn hit_test_scales() {
    assert_eq!(row_at(47, 3, 96), None);
    assert_eq!(row_at(48, 3, 96), Some(0));
    assert_eq!(row_at(48 + 64, 3, 96), Some(2));
    assert_eq!(row_at(48 + 96, 3, 96), None);
    assert_eq!(row_at(96 + 128, 3, 192), Some(2));
}

/// Opening a palette takes the foreground, which deactivates (and so closes) another open palette: one at a time.
static ONE_PALETTE: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[test]
fn open_under_hidden_parent() {
    let _one = ONE_PALETTE.lock().unwrap_or_else(|e| e.into_inner());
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
        let hwnd = open(
            parent,
            7,
            vec![c("Documents"), c("Downloads")],
            &Theme::light(),
            HFONT::default(),
        )
        .unwrap();
        let mut msg = MSG::default();
        while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        assert_eq!(picked(hwnd), None);
        close(hwnd);
        assert!(!IsWindow(Some(hwnd)).as_bool());
        let _ = DestroyWindow(parent);
    }
}

thread_local! {
    static NOTES: std::cell::RefCell<Vec<(u32, Option<String>)>> = const { std::cell::RefCell::new(Vec::new()) };
}

unsafe extern "system" fn rec_parent(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_NOTIFY {
        let hdr = &*(lparam.0 as *const NMHDR);
        NOTES.with(|n| n.borrow_mut().push((hdr.code, picked(hdr.hwndFrom))));
        return LRESULT(0);
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

#[test]
fn accessible_results_and_pick() {
    use fm_core::com::ComInit;
    use windows::Win32::Foundation::CO_E_OBJNOTCONNECTED;

    use crate::acc_test::*;
    let _one = ONE_PALETTE.lock().unwrap_or_else(|e| e.into_inner());
    let _com = ComInit::sta();
    unsafe {
        let hinst = GetModuleHandleW(None).unwrap().into();
        let wc = WNDCLASSW {
            lpfnWndProc: Some(rec_parent),
            hInstance: hinst,
            lpszClassName: w!("FileboxPaletteAccParent"),
            ..Default::default()
        };
        RegisterClassW(&wc);
        let parent = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("FileboxPaletteAccParent"),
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
        // The palette closes when it loses activation, and the windows of the tests running beside this one take
        // it at any moment: that says nothing about its accessible tree, so it stays open here.
        STAY.with(|s| s.set(true));
        let p = open(
            parent,
            7,
            vec![c("Documents"), c("Downloads")],
            &Theme::light(),
            HFONT::default(),
        )
        .unwrap();
        pump();
        NOTES.with(|n| n.borrow_mut().clear());
        let acc = object(p);
        let k = kids(&acc);
        assert_eq!(
            [k[0].name.as_str(), k[1].name.as_str()],
            ["Documents", "Downloads"]
        );
        assert_eq!(k[0].description, "C:\\Documents");
        assert!(k.iter().all(|k| k.role == ROLE_SYSTEM_LISTITEM));
        assert!(
            k.iter()
                .all(|k| k.state & windows::Win32::UI::Controls::STATE_SYSTEM_FOCUSABLE.0 != 0)
        );
        assert_ne!(k[0].state & STATE_SYSTEM_SELECTED, 0);
        assert_eq!(k[1].state & STATE_SYSTEM_SELECTED, 0);
        let mut rc = RECT::default();
        let _ = GetClientRect(p, &mut rc);
        let r = screen(
            p,
            row_rect(
                1,
                rc.right,
                theme::text_dpi(GetDpiForWindow(parent).max(96)),
            ),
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
            ("Command palette", ROLE_SYSTEM_LIST)
        );
        let hk = hook();
        SendMessageW(p, WM_APP_KEY, Some(WPARAM(VK_DOWN.0 as usize)), None);
        let ev = hk.take();
        assert!(
            ev.contains(&(EVENT_OBJECT_FOCUS, p, 2))
                && ev.contains(&(EVENT_OBJECT_SELECTION, p, 2)),
            "{ev:?}"
        );
        // At the last row Down moves nothing: no focus event to repeat it.
        SendMessageW(p, WM_APP_KEY, Some(WPARAM(VK_DOWN.0 as usize)), None);
        assert!(!hk.take().iter().any(|e| e.0 == EVENT_OBJECT_FOCUS));
        drop(hk);
        // The highlighted row is focused while the keyboard is in the palette's search box, which keeps it.
        let k = kids(&acc);
        let in_box = IsChild(p, GetFocus()).as_bool();
        assert_eq!(
            k.iter().map(|k| k.state & STATE_SYSTEM_FOCUSED != 0).collect::<Vec<_>>(),
            [false, in_box]
        );
        // A UI Automation client sees the rows as a list's items, "2 of 2" selected (the search box is a child too).
        let u = uia_kids(p);
        let rows: Vec<_> = u
            .iter()
            .filter(|k| k.0.starts_with("Do"))
            .map(|k| (k.0.as_str(), k.1, k.2, k.3))
            .collect();
        assert_eq!(
            rows,
            [("Documents", 1, 2, false), ("Downloads", 2, 2, true)]
        );
        assert!(IsWindow(Some(p)).as_bool());
        invoke(&acc, 2).unwrap();
        assert_eq!(
            NOTES.with(|n| n.borrow().clone()),
            [(PN_PICK, Some("C:\\Downloads".to_string()))]
        );
        assert!(!IsWindow(Some(p)).as_bool());
        assert_eq!(
            acc.accChildCount().unwrap_err().code(),
            CO_E_OBJNOTCONNECTED
        );
        let _ = DestroyWindow(parent);
    }
}

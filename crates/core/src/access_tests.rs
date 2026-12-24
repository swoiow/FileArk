use std::cell::RefCell;

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::UI::Accessibility::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::w;

use super::*;
use crate::com::ComInit;

thread_local! {
    static SERVER: RefCell<Option<Server>> = const { RefCell::new(None) };
    static TREE: RefCell<Option<Tree>> = const { RefCell::new(None) };
    static INVOKED: RefCell<Vec<usize>> = const { RefCell::new(Vec::new()) };
    static REFUSED: Cell<usize> = const { Cell::new(0) };
}

fn rc(l: i32, t: i32, r: i32, b: i32) -> RECT {
    RECT {
        left: l,
        top: t,
        right: r,
        bottom: b,
    }
}

fn test_tree() -> Tree {
    let it = |name: &str, desc: &str, role, state, rect, action| Item {
        name: name.into(),
        description: desc.into(),
        role,
        state,
        rect,
        action,
        shortcut: String::new(),
    };
    Tree {
        name: "Test".into(),
        role: ROLE_SYSTEM_TOOLBAR,
        focusable: true,
        focus: Some(1),
        items: vec![
            it(
                "Alpha",
                "first",
                ROLE_SYSTEM_PUSHBUTTON,
                0,
                rc(10, 10, 60, 30),
                "Open",
            ),
            Item {
                shortcut: "Ctrl+B".into(),
                ..it(
                    "Beta",
                    "",
                    ROLE_SYSTEM_LISTITEM,
                    STATE_SYSTEM_SELECTED | STATE_SYSTEM_SELECTABLE,
                    rc(70, 10, 120, 30),
                    "Open",
                )
            },
            it(
                "Gamma",
                "",
                ROLE_SYSTEM_PUSHBUTTON,
                STATE_SYSTEM_UNAVAILABLE.0,
                rc(10, 300, 60, 320),
                "Press",
            ),
            it(
                "Hidden",
                "",
                ROLE_SYSTEM_PUSHBUTTON,
                STATE_SYSTEM_INVISIBLE.0,
                RECT::default(),
                "Open",
            ),
        ],
    }
}

unsafe extern "system" fn proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_GETOBJECT if is_client(lparam) => {
            return SERVER
                .with(|s| s.borrow_mut().get_or_insert_with(|| Server::new(hwnd)).answer(wparam));
        }
        WM_ACC_ITEMS if own_send(hwnd, msg, lparam) => {
            return TREE.with(|t| match &*t.borrow() {
                Some(tree) => {
                    let out = unsafe { &mut *(lparam.0 as *mut Tree) };
                    out.name = tree.name.clone();
                    out.role = tree.role;
                    out.focusable = tree.focusable;
                    out.focus = tree.focus;
                    out.items = tree.items.clone();
                    LRESULT(1)
                }
                None => LRESULT(0),
            });
        }
        WM_ACC_ITEMS => {
            REFUSED.with(|r| r.set(r.get() + 1));
            return LRESULT(0);
        }
        WM_ACC_INVOKE => {
            INVOKED.with(|v| v.borrow_mut().push(wparam.0));
            return LRESULT(0);
        }
        // Same as every control: State dies here and takes the server with it.
        WM_NCDESTROY => drop(SERVER.with(|s| s.borrow_mut().take())),
        _ => {}
    }
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

fn window() -> HWND {
    unsafe {
        let wc = WNDCLASSW {
            lpfnWndProc: Some(proc),
            lpszClassName: w!("FileboxAccTest"),
            ..Default::default()
        };
        RegisterClassW(&wc);
        TREE.with(|t| *t.borrow_mut() = Some(test_tree()));
        INVOKED.with(|v| v.borrow_mut().clear());
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("FileboxAccTest"),
            w!("t"),
            WS_POPUP,
            100,
            100,
            300,
            200,
            None,
            None,
            None,
            None,
        )
        .unwrap()
    }
}

fn pump() {
    unsafe {
        let mut m = MSG::default();
        while PeekMessageW(&mut m, None, 0, 0, PM_REMOVE).as_bool() {
            let _ = DispatchMessageW(&m);
        }
    }
}

fn id(n: i32) -> VARIANT {
    VARIANT::from(n)
}

fn screen(h: HWND, x: i32, y: i32) -> POINT {
    let mut p = POINT { x, y };
    unsafe {
        let _ = ClientToScreen(h, &mut p);
    }
    p
}

fn i4(v: &VARIANT) -> i32 {
    assert_eq!(v.vt(), VT_I4);
    unsafe { v.Anonymous.Anonymous.Anonymous.lVal }
}

fn state(acc: &IAccessible, n: i32) -> u32 {
    i4(&unsafe { acc.get_accState(&id(n)) }.unwrap()) as u32
}

fn name(acc: &IAccessible, n: i32) -> String {
    unsafe { acc.get_accName(&id(n)) }.unwrap().display().to_string()
}

fn loc(acc: &IAccessible, n: i32) -> (i32, i32, i32, i32) {
    let (mut x, mut y, mut w, mut h) = (0, 0, 0, 0);
    unsafe { acc.accLocation(&mut x, &mut y, &mut w, &mut h, &id(n)) }.unwrap();
    (x, y, w, h)
}

#[test]
fn answers_wm_getobject_with_the_items() {
    let _com = ComInit::sta();
    let h = window();
    let acc = object(h).unwrap();
    assert_eq!(unsafe { acc.accChildCount() }.unwrap(), 4);
    assert_eq!(
        ["Alpha", "Beta", "Gamma", "Hidden"],
        [1, 2, 3, 4].map(|n| name(&acc, n))
    );
    let role = |n| i4(&unsafe { acc.get_accRole(&id(n)) }.unwrap()) as u32;
    assert_eq!(role(1), ROLE_SYSTEM_PUSHBUTTON);
    assert_eq!(role(2), ROLE_SYSTEM_LISTITEM);
    assert_eq!(role(0), ROLE_SYSTEM_TOOLBAR);
    assert_eq!(
        unsafe { acc.get_accDescription(&id(1)) }.unwrap().display().to_string(),
        "first"
    );
    assert_eq!(
        unsafe { acc.get_accKeyboardShortcut(&id(2)) }.unwrap().display().to_string(),
        "Ctrl+B"
    );
    assert_eq!(
        unsafe { acc.get_accKeyboardShortcut(&id(1)) }.unwrap_err().code(),
        DISP_E_MEMBERNOTFOUND
    );
    let s3 = state(&acc, 3);
    assert_ne!(s3 & STATE_SYSTEM_UNAVAILABLE.0, 0);
    assert_ne!(s3 & STATE_SYSTEM_OFFSCREEN.0, 0);
    let s2 = state(&acc, 2);
    assert_eq!(
        s2 & (STATE_SYSTEM_SELECTED | STATE_SYSTEM_SELECTABLE),
        STATE_SYSTEM_SELECTED | STATE_SYSTEM_SELECTABLE
    );
    assert_ne!(s2 & STATE_SYSTEM_FOCUSABLE.0, 0);
    assert_eq!(s2 & STATE_SYSTEM_FOCUSED != 0, unsafe { GetFocus() } == h);
    assert_eq!(name(&acc, 0), "Test");
    let s0 = state(&acc, 0);
    assert_ne!(s0 & STATE_SYSTEM_FOCUSABLE.0, 0);
    assert_ne!(s0 & STATE_SYSTEM_INVISIBLE.0, 0);
    let p = screen(h, 10, 10);
    assert_eq!(loc(&acc, 1), (p.x, p.y, 50, 20));
    let mut wr = RECT::default();
    unsafe { GetWindowRect(h, &mut wr).unwrap() };
    assert_eq!(
        loc(&acc, 0),
        (wr.left, wr.top, wr.right - wr.left, wr.bottom - wr.top)
    );
    assert!(unsafe { acc.accParent() }.is_ok());
    drop(acc);
    unsafe { DestroyWindow(h).unwrap() };
}

#[test]
fn set_name_names_a_plain_edit() {
    let _com = ComInit::sta();
    let edit = unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("EDIT"),
            w!(""),
            WS_POPUP,
            0,
            0,
            100,
            20,
            None,
            None,
            None,
            None,
        )
    }
    .unwrap();
    let acc = object(edit).unwrap();
    // Not asserted empty: oleacc borrows a nearby label's text, and parallel tests make windows of their own.
    assert_ne!(name(&acc, 0), "Search");
    set_name(edit, "Search").unwrap();
    assert_eq!(name(&object(edit).unwrap(), 0), "Search");
    drop(acc);
    unsafe { DestroyWindow(edit).unwrap() };
}

#[test]
fn navigation_and_hit_testing() {
    let _com = ComInit::sta();
    let h = window();
    let acc = object(h).unwrap();
    // A child comes back as its own object (VT_DISPATCH), the window's object itself as CHILDID_SELF.
    let which = |v: VARIANT| match v.vt() {
        VT_I4 => {
            assert_eq!(i4(&v), 0);
            "self".to_string()
        }
        _ => name(
            &IDispatch::try_from(&v).unwrap().cast::<IAccessible>().unwrap(),
            0,
        ),
    };
    let nav = |d: u32, n: i32| unsafe { acc.accNavigate(d as i32, &id(n)) }.unwrap();
    assert_eq!(which(nav(NAVDIR_FIRSTCHILD, 0)), "Alpha");
    assert_eq!(which(nav(NAVDIR_LASTCHILD, 0)), "Hidden");
    assert_eq!(which(nav(NAVDIR_NEXT, 1)), "Beta");
    assert!(nav(NAVDIR_NEXT, 4).is_empty());
    assert!(nav(NAVDIR_PREVIOUS, 1).is_empty());
    assert!(nav(NAVDIR_LEFT, 1).is_empty());
    assert!(nav(NAVDIR_NEXT, 0).is_empty());
    let hit = |x, y| unsafe { acc.accHitTest(x, y) }.unwrap();
    let p = screen(h, 95, 20);
    assert_eq!(which(hit(p.x, p.y)), "Beta");
    let p = screen(h, 200, 150);
    assert_eq!(which(hit(p.x, p.y)), "self");
    let p = screen(h, 0, 0);
    assert_eq!(which(hit(p.x, p.y)), "self");
    let p = screen(h, -50, 20);
    assert!(hit(p.x, p.y).is_empty());
    assert_eq!(which(unsafe { acc.accSelection() }.unwrap()), "Beta");
    let focus = unsafe { acc.accFocus() }.unwrap();
    if unsafe { GetFocus() } == h {
        assert_eq!(which(focus), "Beta")
    } else {
        assert!(focus.is_empty())
    }
    drop(acc);
    unsafe { DestroyWindow(h).unwrap() };
}

#[test]
fn bad_child_ids_are_invalid_arg() {
    let _com = ComInit::sta();
    let h = window();
    let acc = object(h).unwrap();
    for v in [id(5), id(-1), VARIANT::from("x")] {
        assert_eq!(
            unsafe { acc.get_accName(&v) }.unwrap_err().code(),
            E_INVALIDARG
        );
    }
    assert_eq!(
        unsafe { acc.get_accChild(&id(0)) }.unwrap_err().code(),
        E_INVALIDARG
    );
    assert_eq!(
        unsafe { acc.get_accChild(&id(5)) }.unwrap_err().code(),
        E_INVALIDARG
    );
    assert_eq!(
        unsafe { acc.get_accValue(&id(0)) }.unwrap_err().code(),
        DISP_E_MEMBERNOTFOUND
    );
    drop(acc);
    unsafe { DestroyWindow(h).unwrap() };
}

/// What NVDA does with a focus event: the item's own object, then IAccessible2 through QueryService, then
/// groupPosition; the window's object has no IAccessible2.
#[test]
fn an_item_object_answers_iaccessible2_group_position() {
    use windows::Win32::System::Com::{CoTaskMemFree, IServiceProvider};
    let _com = ComInit::sta();
    let h = window();
    let mut t = test_tree();
    t.items = [
        ("A", ROLE_SYSTEM_LISTITEM),
        ("B", ROLE_SYSTEM_LISTITEM),
        ("C", ROLE_SYSTEM_LISTITEM),
        ("New", ROLE_SYSTEM_PUSHBUTTON),
    ]
    .map(|(name, role)| Item {
        name: name.into(),
        role,
        rect: rc(0, 0, 10, 10),
        ..Default::default()
    })
    .into();
    TREE.with(|x| *x.borrow_mut() = Some(t));
    let acc = object(h).unwrap();
    let item = |n: i32| unsafe { acc.get_accChild(&id(n)) }.unwrap().cast::<IAccessible>().unwrap();
    let b = item(2);
    assert_eq!(name(&b, 0), "B");
    assert_eq!(
        i4(&unsafe { b.get_accRole(&id(0)) }.unwrap()) as u32,
        ROLE_SYSTEM_LISTITEM
    );
    assert_eq!(unsafe { b.accChildCount() }.unwrap(), 0);
    assert_eq!(
        unsafe { b.get_accName(&id(1)) }.unwrap_err().code(),
        E_INVALIDARG
    );
    assert_eq!(
        name(
            &unsafe { b.accParent() }.unwrap().cast::<IAccessible>().unwrap(),
            0
        ),
        "Test"
    );
    let step = |a: &IAccessible, d: u32| unsafe { a.accNavigate(d as i32, &id(0)) }.unwrap();
    let sibling = |v: VARIANT| {
        name(
            &IDispatch::try_from(&v).unwrap().cast::<IAccessible>().unwrap(),
            0,
        )
    };
    assert_eq!(
        (
            sibling(step(&b, NAVDIR_NEXT)),
            sibling(step(&b, NAVDIR_PREVIOUS))
        ),
        ("C".to_string(), "A".to_string())
    );
    assert!(
        step(&item(1), NAVDIR_PREVIOUS).is_empty()
            && step(&item(4), NAVDIR_NEXT).is_empty()
            && step(&b, NAVDIR_FIRSTCHILD).is_empty()
    );
    let ia2 = |a: &IAccessible| -> Result<IAccessible2> {
        let sp: IServiceProvider = a.cast()?;
        unsafe { sp.QueryService::<IAccessible2>(&IAccessible::IID) }
    };
    assert!(
        ia2(&acc).is_err(),
        "the window's object has child ids, which IAccessible2 cannot express"
    );
    let group = |a: &IAccessible| {
        let x = ia2(a).unwrap();
        let (mut level, mut size, mut pos) = (-1, -1, -1);
        let hr = unsafe { x.groupPosition(&mut level, &mut size, &mut pos) };
        assert_eq!(hr, if size > 0 { S_OK } else { S_FALSE }, "no set, no S_OK");
        let (mut uid, mut win, mut role) = (0, HWND::default(), 0);
        assert_eq!(
            unsafe {
                (
                    x.uniqueID(&mut uid),
                    x.windowHandle(&mut win),
                    x.role(&mut role),
                )
            },
            (S_OK, S_OK, S_OK)
        );
        assert_eq!(win, h);
        (level, pos, size, uid, role as u32)
    };
    assert_eq!(group(&b), (0, 2, 3, 2, ROLE_SYSTEM_LISTITEM));
    assert_eq!(
        group(&item(4)),
        (0, 0, 0, 4, ROLE_SYSTEM_PUSHBUTTON),
        "a button alone in its run has no set"
    );
    // Its identity is the simple element's, so the PositionInSet annotation (keyed on it) still applies.
    let (mut s, mut n) = (std::ptr::null_mut(), 0);
    unsafe { b.cast::<IAccIdentity>().unwrap().GetIdentityString(0, &mut s, &mut n) }.unwrap();
    let (mut hw, mut obj, mut kid) = (HWND::default(), 0, 0);
    let svc: IAccPropServices = unsafe {
        windows::Win32::System::Com::CoCreateInstance(
            &CAccPropServices,
            None,
            windows::Win32::System::Com::CLSCTX_INPROC_SERVER,
        )
    }
    .unwrap();
    unsafe {
        svc.DecomposeHwndIdentityString(
            std::slice::from_raw_parts(s, n as usize),
            &mut hw,
            &mut obj,
            &mut kid,
        )
    }
    .unwrap();
    unsafe { CoTaskMemFree(Some(s as _)) };
    assert_eq!((hw, obj as i32, kid), (h, OBJID_CLIENT.0, 2));
    // The list changed under a kept object ("A" went, so index 1 is "C"): it invokes nothing.
    TREE.with(|x| x.borrow_mut().as_mut().unwrap().items.remove(0));
    assert_eq!(
        unsafe { b.accDoDefaultAction(&id(0)) }.unwrap_err().code(),
        CO_E_OBJNOTCONNECTED
    );
    // The window gone: the item's object is cut off with the window's.
    unsafe { DestroyWindow(h).unwrap() };
    assert_eq!(
        unsafe { b.get_accName(&id(0)) }.unwrap_err().code(),
        CO_E_OBJNOTCONNECTED
    );
}

#[test]
fn default_action_is_posted_and_refused_when_unavailable() {
    let _com = ComInit::sta();
    let h = window();
    let acc = object(h).unwrap();
    assert_eq!(
        unsafe { acc.get_accDefaultAction(&id(1)) }.unwrap().display().to_string(),
        "Open"
    );
    assert_eq!(
        unsafe { acc.get_accDefaultAction(&id(0)) }.unwrap_err().code(),
        DISP_E_MEMBERNOTFOUND
    );
    unsafe { acc.accDoDefaultAction(&id(1)) }.unwrap();
    assert!(INVOKED.with(|v| v.borrow().is_empty()));
    pump();
    assert_eq!(INVOKED.with(|v| v.borrow().clone()), [0]);
    INVOKED.with(|v| v.borrow_mut().clear());
    assert_eq!(
        unsafe { acc.accDoDefaultAction(&id(3)) }.unwrap_err().code(),
        DISP_E_MEMBERNOTFOUND
    );
    pump();
    assert!(INVOKED.with(|v| v.borrow().is_empty()));
    drop(acc);
    unsafe { DestroyWindow(h).unwrap() };
}

#[test]
fn a_held_object_outlives_the_window() {
    let _com = ComInit::sta();
    let h = window();
    let acc = object(h).unwrap();
    let saved = TREE.with(|t| t.borrow_mut().take());
    assert_eq!(
        unsafe { acc.accChildCount() }.unwrap_err().code(),
        CO_E_OBJNOTCONNECTED
    );
    TREE.with(|t| *t.borrow_mut() = saved);
    assert_eq!(unsafe { acc.accChildCount() }.unwrap(), 4);
    unsafe { DestroyWindow(h).unwrap() };
    assert_eq!(
        unsafe { acc.accChildCount() }.unwrap_err().code(),
        CO_E_OBJNOTCONNECTED
    );
    assert_eq!(
        unsafe { acc.get_accName(&id(0)) }.unwrap_err().code(),
        CO_E_OBJNOTCONNECTED
    );
    assert_eq!(
        unsafe { acc.accDoDefaultAction(&id(1)) }.unwrap_err().code(),
        CO_E_OBJNOTCONNECTED
    );
    drop(acc);
}

#[test]
fn another_thread_gets_a_proxy_to_the_window_thread() {
    use windows::Win32::System::Com::IAgileObject;
    let _com = ComInit::sta();
    let h = window();
    let target = h.0 as isize;
    let (tx, rx) = std::sync::mpsc::channel();
    let (go_tx, go) = std::sync::mpsc::channel::<()>();
    let client = std::thread::spawn(move || {
        let _com = ComInit::mta();
        let acc = object(HWND(target as *mut _)).unwrap();
        // A proxy: every call runs on the window's thread, never on this one next to the window's own code.
        let agile = acc.cast::<IAgileObject>().is_ok();
        let names =
            [0, 1, 4].map(|n| unsafe { acc.get_accName(&id(n)) }.map(|b| b.display().to_string()));
        let role = unsafe { acc.get_accRole(&id(2)) }.map(|v| i4(&v) as u32);
        tx.send((agile, names, role)).unwrap();
        // The window is gone: the proxy is cut off (CoDisconnectObject), it does not reach a dead or reused HWND.
        go.recv().unwrap();
        unsafe { acc.accChildCount() }.is_err()
    });
    let (agile, names, role) = loop {
        pump();
        if let Ok(r) = rx.try_recv() {
            break r;
        }
        std::thread::yield_now();
    };
    assert!(
        !agile,
        "another thread's calls must reach the window thread through a proxy"
    );
    // Not even on its own thread: the object (a Cell, no locks) must never be handed out as free-threaded.
    let direct = SERVER.with(|s| s.borrow().as_ref().unwrap().0.to_interface::<IUnknown>());
    assert!(direct.cast::<IAgileObject>().is_err());
    assert_eq!(names.map(|n| n.unwrap()), ["Test", "Alpha", "Hidden"]);
    assert_eq!(role.unwrap(), ROLE_SYSTEM_LISTITEM);
    drop(direct);
    unsafe { DestroyWindow(h).unwrap() };
    go_tx.send(()).unwrap();
    while !client.is_finished() {
        pump();
        std::thread::yield_now();
    }
    assert!(
        client.join().unwrap(),
        "a call after the window died must fail"
    );
}

#[test]
fn only_our_own_send_of_a_pointer_message_is_read() {
    let _c = ComInit::sta();
    let h = window();
    REFUSED.with(|r| r.set(0));
    // Ours: filled.
    let mut tree = Tree::default();
    assert_eq!(
        send_own(
            h,
            WM_ACC_ITEMS,
            WPARAM(0),
            LPARAM(&mut tree as *mut Tree as isize)
        )
        .0,
        1
    );
    assert_eq!(tree.name, "Test");
    assert!(
        !own_send(h, WM_ACC_ITEMS, LPARAM(&mut tree as *mut Tree as isize)),
        "the mark ends with the send"
    );
    // The same message posted to the window (as another program could), even with a pointer that is valid here.
    let mut posted = Tree::default();
    unsafe {
        PostMessageW(
            Some(h),
            WM_ACC_ITEMS,
            WPARAM(0),
            LPARAM(&mut posted as *mut Tree as isize),
        )
        .unwrap()
    };
    pump();
    assert!(posted.name.is_empty());
    // A plain send, and a send from another thread.
    assert_eq!(
        unsafe {
            SendMessageW(
                h,
                WM_ACC_ITEMS,
                None,
                Some(LPARAM(&mut posted as *mut Tree as isize)),
            )
        }
        .0,
        0
    );
    let target = h.0 as isize;
    let other = std::thread::spawn(move || {
        let mut t = Tree::default();
        let r = unsafe {
            SendMessageW(
                HWND(target as *mut _),
                WM_ACC_ITEMS,
                None,
                Some(LPARAM(&mut t as *mut Tree as isize)),
            )
        };
        (r.0, t.name)
    });
    while !other.is_finished() {
        pump();
        std::thread::yield_now();
    }
    assert_eq!(other.join().unwrap(), (0, String::new()));
    assert_eq!(
        REFUSED.with(|r| r.get()),
        3,
        "posted, plain send, other thread"
    );
    assert!(posted.name.is_empty());
    // Nested sends keep the outer mark.
    let outer = LPARAM(1234);
    SENDING.set((h.0 as isize, WM_NOTIFY, outer.0));
    let mut inner = Tree::default();
    assert_eq!(
        send_own(
            h,
            WM_ACC_ITEMS,
            WPARAM(0),
            LPARAM(&mut inner as *mut Tree as isize)
        )
        .0,
        1
    );
    assert!(own_send(h, WM_NOTIFY, outer));
    // The same pointer reaching another window, or under another message id, while our send is on the stack.
    let other = HWND((h.0 as isize + 2) as *mut _);
    assert!(!own_send(other, WM_NOTIFY, outer), "wrong window");
    assert!(!own_send(h, WM_ACC_ITEMS, outer), "wrong message");
    SENDING.set((0, 0, 0));
    unsafe { DestroyWindow(h).unwrap() };
}

fn kinds(roles: &[(u32, u32)]) -> Vec<Item> {
    roles
        .iter()
        .map(|&(role, state)| Item {
            role,
            state,
            ..Default::default()
        })
        .collect()
}

#[test]
fn a_set_is_a_run_of_shown_items_of_one_kind() {
    let hid = STATE_SYSTEM_INVISIBLE.0;
    // Home: two tiles, three pills, two rows; a tab strip: three tabs and New tab; a toolbar mixing button kinds.
    let home = kinds(&[
        (ROLE_SYSTEM_LISTITEM, 0),
        (ROLE_SYSTEM_LISTITEM, 0),
        (ROLE_SYSTEM_PAGETAB, 0),
        (ROLE_SYSTEM_PAGETAB, 0),
        (ROLE_SYSTEM_PAGETAB, 0),
        (ROLE_SYSTEM_LISTITEM, 0),
        (ROLE_SYSTEM_LISTITEM, 0),
    ]);
    assert_eq!(
        (0..7).map(|i| position(&home, i)).collect::<Vec<_>>(),
        [
            Some((1, 2)),
            Some((2, 2)),
            Some((1, 3)),
            Some((2, 3)),
            Some((3, 3)),
            Some((1, 2)),
            Some((2, 2))
        ]
    );
    let tabs = kinds(&[
        (ROLE_SYSTEM_PAGETAB, 0),
        (ROLE_SYSTEM_PAGETAB, 0),
        (ROLE_SYSTEM_PAGETAB, 0),
        (ROLE_SYSTEM_PUSHBUTTON, 0),
    ]);
    assert_eq!(
        (0..4).map(|i| position(&tabs, i)).collect::<Vec<_>>(),
        [Some((1, 3)), Some((2, 3)), Some((3, 3)), None]
    );
    // A hidden button neither counts nor splits the run; a status text has no set.
    let bar = kinds(&[
        (ROLE_SYSTEM_PUSHBUTTON, 0),
        (ROLE_SYSTEM_PUSHBUTTON, hid),
        (ROLE_SYSTEM_BUTTONMENU, 0),
        (ROLE_SYSTEM_STATICTEXT, 0),
        (ROLE_SYSTEM_PUSHBUTTON, 0),
    ]);
    assert_eq!(
        (0..5).map(|i| position(&bar, i)).collect::<Vec<_>>(),
        [Some((1, 2)), None, Some((2, 2)), None, None]
    );
    assert_eq!(
        position(&kinds(&[(ROLE_SYSTEM_LISTITEM, 0)]), 0),
        Some((1, 1)),
        "one recent file is still 1 of 1"
    );
}

#[test]
fn a_uia_client_reads_position_in_set() {
    use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
    let _com = ComInit::sta();
    let h = window();
    let mut t = test_tree();
    t.items = [
        ("A", ROLE_SYSTEM_LISTITEM),
        ("B", ROLE_SYSTEM_LISTITEM),
        ("C", ROLE_SYSTEM_LISTITEM),
        ("New", ROLE_SYSTEM_PUSHBUTTON),
    ]
    .map(|(name, role)| Item {
        name: name.into(),
        role,
        rect: rc(0, 0, 10, 10),
        ..Default::default()
    })
    .into();
    TREE.with(|x| *x.borrow_mut() = Some(t));
    let target = h.0 as isize;
    // A native UIA client on another thread, as Narrator is in another process: the MSAA proxy plus the annotation.
    let client = std::thread::spawn(move || {
        let _com = ComInit::mta();
        unsafe {
            let u: IUIAutomation =
                CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER).unwrap();
            let walk = u.RawViewWalker().unwrap();
            let mut out = Vec::new();
            let mut k = walk
                .GetFirstChildElement(&u.ElementFromHandle(HWND(target as *mut _)).unwrap())
                .ok();
            while let Some(e) = k {
                let get = |id| i4(&e.GetCurrentPropertyValue(id).unwrap());
                out.push((
                    e.CurrentName().unwrap().display().to_string(),
                    get(UIA_PositionInSetPropertyId),
                    get(UIA_SizeOfSetPropertyId),
                ));
                k = walk.GetNextSiblingElement(&e).ok();
            }
            out
        }
    });
    while !client.is_finished() {
        pump();
        std::thread::yield_now();
    }
    let got = client.join().unwrap();
    assert_eq!(
        got,
        [("A", 1, 3), ("B", 2, 3), ("C", 3, 3), ("New", 0, 0)].map(|(n, p, s)| (
            n.to_string(),
            p,
            s
        ))
    );
    unsafe { DestroyWindow(h).unwrap() };
}

#[test]
fn ids_and_objids() {
    assert_eq!(child_id(None), 0);
    assert_eq!(child_id(Some(0)), 1);
    assert!(is_client(LPARAM(-4)));
    assert!(is_client(LPARAM(0xFFFF_FFFC)));
    assert!(!is_client(LPARAM(-25)));
    assert!(!is_client(LPARAM(0)));
}

use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW,
    DestroyWindow,
    MSG,
    PM_REMOVE,
    PeekMessageW,
    WINDOW_EX_STYLE,
    WM_APP,
    WS_OVERLAPPEDWINDOW,
};
use windows::core::{PCWSTR, w};

use super::*;

unsafe fn window() -> HWND {
    CreateWindowExW(
        WINDOW_EX_STYLE(0),
        w!("STATIC"),
        PCWSTR::null(),
        WS_OVERLAPPEDWINDOW,
        0,
        0,
        10,
        10,
        None,
        None,
        None,
        None,
    )
    .unwrap()
}

#[test]
fn payloads_arrive_one_per_message_in_order() {
    static Q: Mailbox<String> = Mailbox::new();
    unsafe {
        let h = window();
        for s in ["a", "b", "c"] {
            assert!(Q.post(h.0 as isize, WM_APP + 1, s.to_string()).is_ok());
        }
        let mut got = Vec::new();
        let mut m = MSG::default();
        while PeekMessageW(&mut m, Some(h), WM_APP + 1, WM_APP + 1, PM_REMOVE).as_bool() {
            assert_eq!(m.lParam.0, 0, "no pointer in the message");
            got.extend(Q.take(h));
        }
        assert_eq!(got, ["a", "b", "c"]);
        let _ = DestroyWindow(h);
    }
}

#[test]
fn a_bare_message_on_an_empty_queue_does_nothing() {
    static Q: Mailbox<Box<u32>> = Mailbox::new();
    unsafe {
        let h = window();
        assert!(Q.take(h).is_none());
        let _ = DestroyWindow(h);
    }
}

#[test]
fn another_windows_payload_is_not_delivered_and_a_gone_window_keeps_none() {
    static Q: Mailbox<u32> = Mailbox::new();
    unsafe {
        let (a, b) = (window(), window());
        assert!(Q.post(a.0 as isize, WM_APP + 2, 1).is_ok());
        assert!(Q.post(b.0 as isize, WM_APP + 2, 2).is_ok());
        assert_eq!(Q.take(b), Some(2));
        assert_eq!(Q.take(b), None, "a's payload stays a's");
        Q.forget(a);
        assert_eq!(Q.take(a), None);
        let _ = DestroyWindow(a);
        let _ = DestroyWindow(b);
        // A post to a window that is gone fails and leaves nothing queued.
        assert_eq!(
            Q.post(a.0 as isize, WM_APP + 2, 3),
            Err(3),
            "the payload comes back"
        );
        assert!(Q.lock().1.is_empty());
    }
}

#[test]
fn a_payload_no_longer_wanted_is_not_left_queued() {
    static Q: Mailbox<u32> = Mailbox::new();
    unsafe {
        let h = window();
        // The receiver gave up (and drained) while the worker was producing: it gets its payload back.
        assert_eq!(Q.post_while(h.0 as isize, WM_APP + 3, 1, || false), Err(1));
        assert!(Q.lock().1.is_empty());
        assert_eq!(Q.post_while(h.0 as isize, WM_APP + 3, 2, || true), Ok(()));
        assert_eq!(Q.take(h), Some(2));
        let _ = DestroyWindow(h);
    }
}

#[test]
fn retiring_one_generation_keeps_the_others_waiting() {
    static Q: Mailbox<(u32, &'static str)> = Mailbox::new();
    unsafe {
        let h = window();
        assert!(Q.post(h.0 as isize, WM_APP + 4, (1, "old")).is_ok());
        assert!(Q.post(h.0 as isize, WM_APP + 4, (2, "current")).is_ok());
        assert!(Q.post(h.0 as isize, WM_APP + 4, (1, "older")).is_ok());
        Q.forget_where(|(generation, _)| *generation == 1);
        assert_eq!(Q.take(h), Some((2, "current")));
        assert_eq!(Q.take(h), None);
        let _ = DestroyWindow(h);
    }
}

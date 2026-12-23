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

#[test]
fn forgotten_payload_releases_its_owned_resource() {
    struct Payload(std::sync::Arc<std::sync::atomic::AtomicUsize>);
    impl Drop for Payload {
        fn drop(&mut self) {
            assert!(
                Q.0.try_lock().is_ok(),
                "destructor must not hold mailbox lock"
            );
            self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }
    }
    static Q: Mailbox<Payload> = Mailbox::new();
    let drops = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    unsafe {
        let h = window();
        assert!(Q.post(h.0 as isize, WM_APP + 5, Payload(drops.clone())).is_ok());
        Q.forget(h);
        assert_eq!(drops.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert!(Q.take(h).is_none());
        let _ = DestroyWindow(h);
    }
}

#[test]
fn streaming_mailbox_waits_for_space_and_cancel_retires_waiter() {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    static Q: Mailbox<u32> = Mailbox::new();
    unsafe {
        let h = window();
        let hwnd = h.0 as isize;
        assert_eq!(Q.post(hwnd, WM_APP + 6, 1), Ok(()));
        let (waiting, observed) = std::sync::mpsc::channel();
        let noticed = AtomicUsize::new(0);
        std::thread::scope(|scope| {
            let producer = scope.spawn(|| {
                Q.post_bounded(
                    hwnd,
                    WM_APP + 6,
                    2,
                    || {
                        if noticed.fetch_add(1, Ordering::Relaxed) == 1 {
                            let _ = waiting.send(());
                        }
                        true
                    },
                    1,
                )
            });
            let observed = observed.recv_timeout(Duration::from_secs(2));
            let first = Q.take(h);
            let result = producer.join().unwrap();
            observed.unwrap();
            assert_eq!(first, Some(1));
            assert_eq!(result, Ok(()));
        });
        let (waiting, observed) = std::sync::mpsc::channel();
        let noticed = AtomicUsize::new(0);
        let cancelled = AtomicBool::new(false);
        std::thread::scope(|scope| {
            let producer = scope.spawn(|| {
                Q.post_bounded(
                    hwnd,
                    WM_APP + 6,
                    3,
                    || {
                        if noticed.fetch_add(1, Ordering::Relaxed) == 1 {
                            let _ = waiting.send(());
                        }
                        !cancelled.load(Ordering::Relaxed)
                    },
                    1,
                )
            });
            let observed = observed.recv_timeout(Duration::from_secs(2));
            cancelled.store(true, Ordering::Relaxed);
            Q.1.notify_all();
            let result = producer.join().unwrap();
            observed.unwrap();
            assert_eq!(result, Err(3));
        });
        assert_eq!(Q.take(h), Some(2));
        assert_eq!(Q.take(h), None);
        let _ = DestroyWindow(h);
    }
}

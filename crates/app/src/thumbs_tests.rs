use std::time::{Duration, Instant};

use windows::Win32::Graphics::Gdi::{BITMAP, GetObjectW};
use windows::Win32::UI::Shell::SHParseDisplayName;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{HSTRING, PCWSTR, w};

use super::*;

const MSG_ID: u32 = WM_APP + 77;

#[test]
fn visible_range_table() {
    assert_eq!(visible_range(0, 10, 100, 5), 0..15);
    assert_eq!(visible_range(50, 10, 100, 5), 45..65);
    assert_eq!(visible_range(95, 10, 100, 5), 90..100);
    assert_eq!(visible_range(0, 10, 3, 5), 0..3);
    assert_eq!(visible_range(0, 10, 0, 5), 0..0);
    assert_eq!(visible_range(200, 10, 100, 5), 100..100);
    assert_eq!(visible_range(-20, 10, 100, 5), 0..0);
}

fn temp_pidl() -> Pidl {
    let mut p = std::ptr::null_mut();
    unsafe {
        SHParseDisplayName(
            &HSTRING::from(std::env::temp_dir().as_os_str()),
            None,
            &mut p,
            0,
            None,
        )
    }
    .unwrap();
    unsafe { Pidl::from_raw(p) }
}

/// The payload a MSG_ID message announced, which carries no handle itself.
fn taken(m: &MSG) -> Done {
    assert_eq!((m.wParam.0, m.lParam.0), (0, 0), "no handle in the message");
    DONE.take(m.hwnd).expect("a payload per message")
}

/// A message-only window of the calling thread, titled with its id: every worker of a test build has one.
pub(super) fn message_window() -> HWND {
    let title = HSTRING::from(format!("rexplorer-thumbs-pump-{}", unsafe {
        GetCurrentThreadId()
    }));
    unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("STATIC"),
            &title,
            WINDOW_STYLE(0),
            0,
            0,
            0,
            0,
            Some(HWND_MESSAGE),
            None,
            None,
            None,
        )
    }
    .unwrap()
}

#[test]
fn the_worker_pumps_while_it_waits() {
    // A message sent to a window of the worker's thread is answered while no request is queued: blocked in a
    // plain channel read, the send would time out. The window is `message_window`, not COM's apartment window:
    // COM makes that one only when the apartment marshals, which depends on what else the process has done.
    let _com = ComInit::sta();
    let hwnd = unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("STATIC"),
            PCWSTR::null(),
            WS_OVERLAPPEDWINDOW,
            0,
            0,
            80,
            60,
            None,
            None,
            None,
            None,
        )
    }
    .unwrap();
    let t = start(hwnd, MSG_ID);
    let end = Instant::now() + Duration::from_secs(5);
    while t.thread.load(Ordering::SeqCst) == 0 && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(10));
    }
    let tid = t.thread.load(Ordering::SeqCst);
    // After a first thumbnail: the worker has served a request and waits again.
    assert!(t.request(1, temp_pidl(), 32, false).is_some());
    let m = wait_msg(5000).expect("a first thumbnail");
    assert!(taken(&m).bitmap.is_some());
    // Found by its title in one call: a walk over the windows of other tests' workers ends early when one goes.
    let title = HSTRING::from(format!("rexplorer-thumbs-pump-{tid}"));
    let own = unsafe { FindWindowExW(Some(HWND_MESSAGE), None, w!("STATIC"), &title) }
        .expect("the worker's own window");
    std::thread::sleep(Duration::from_millis(200));
    let mut out = 0usize;
    let answered = unsafe {
        SendMessageTimeoutW(
            own,
            WM_NULL,
            WPARAM(0),
            LPARAM(0),
            SMTO_ABORTIFHUNG,
            2000,
            Some(&mut out),
        )
    };
    assert_ne!(answered.0, 0, "the idle worker answers a sent message");
    // It still serves requests afterwards, and stops when dropped.
    assert!(t.request(1, temp_pidl(), 32, true).is_some());
    let m = wait_msg(5000).expect("a request after the pump");
    assert!(taken(&m).bitmap.is_some());
    drop(t);
    let _ = unsafe { DestroyWindow(hwnd) };
}

/// Waits up to `ms` for MSG_ID; None on timeout.
fn wait_msg(ms: u64) -> Option<MSG> {
    let end = Instant::now() + Duration::from_millis(ms);
    while Instant::now() < end {
        let mut m = MSG::default();
        if unsafe { PeekMessageW(&mut m, None, MSG_ID, MSG_ID, PM_REMOVE) }.as_bool() {
            return Some(m);
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    None
}

#[test]
fn delivers_bitmap_and_drops_stale_generation() {
    let _com = ComInit::sta();
    let hwnd = unsafe {
        CreateWindowExW(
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
    }
    .unwrap();
    let t = start(hwnd, MSG_ID);
    assert!(t.request(7, temp_pidl(), 64, false).is_some());
    let m = wait_msg(5000).expect("no thumbnail within 5s");
    let d = taken(&m);
    assert_eq!(d.id, 7);
    let mut bm = BITMAP::default();
    let n = unsafe {
        GetObjectW(
            HGDIOBJ(d.bitmap.expect("a rendered bitmap").0),
            size_of::<BITMAP>() as i32,
            Some(&mut bm as *mut _ as *mut _),
        )
    };
    assert!(
        n > 0 && (bm.bmWidth, bm.bmHeight.abs()) == (64, 64),
        "fitted to the request's size on the worker"
    );
    assert!(d.bitmap.is_some());

    let old = t.generation();
    t.invalidate();
    assert_eq!(t.generation(), old + 1);
    assert!(t.request_with_generation(old, 8, temp_pidl(), 64, false).is_none());
    assert!(wait_msg(1000).is_none(), "stale request was delivered");
    // A current-generation request still works after invalidate.
    assert!(t.request(9, temp_pidl(), 64, true).is_some());
    let m = wait_msg(5000).expect("no icon within 5s");
    assert!(taken(&m).bitmap.is_some());

    drop(t);
    let _ = unsafe { DestroyWindow(hwnd) };
}

#[test]
fn skips_requests_outside_the_window_until_invalidate() {
    let _com = ComInit::sta();
    let hwnd = unsafe {
        CreateWindowExW(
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
    }
    .unwrap();
    let t = start(hwnd, MSG_ID);
    t.set_window(0..5);
    assert!(
        t.in_window(4) && !t.in_window(5) && !t.in_window(9),
        "what the UI asks before requesting"
    );
    assert!(t.request(9, temp_pidl(), 64, true).is_none());
    assert!(t.request(2, temp_pidl(), 64, true).is_some());
    let m = wait_msg(5000).expect("the request inside the window is delivered");
    let d = taken(&m);
    assert_eq!(d.id, 2);
    assert!(d.bitmap.is_some());
    assert!(
        wait_msg(1000).is_none(),
        "the request outside the window was rendered"
    );
    // The listing token in the high bits does not matter: only the item index is compared.
    assert!(t.request((3 << 32) | 4, temp_pidl(), 64, true).is_some());
    let m = wait_msg(5000).expect("item 4 is inside 0..5");
    assert!(taken(&m).bitmap.is_some());
    t.invalidate();
    assert!(t.in_window(9));
    assert!(t.request(9, temp_pidl(), 64, true).is_some());
    let m = wait_msg(5000).expect("invalidate opens the window again");
    let d = taken(&m);
    assert_eq!(d.id, 9);
    assert!(d.bitmap.is_some());
    drop(t);
    let _ = unsafe { DestroyWindow(hwnd) };
}

#[test]
fn reservation_stays_charged_until_its_real_owner_drops() {
    static POOL: Mutex<(u64, usize)> = Mutex::new((0, 0));
    let mut held = (0..MAX_REQUESTS)
        .map(|_| Reservation::acquire_from(&POOL, 32).expect("small request"))
        .collect::<Vec<_>>();
    assert!(Reservation::acquire_from(&POOL, 32).is_none());
    let retired = held.pop().unwrap();
    let finished = retired.finished.clone();
    assert!(!finished.load(Ordering::Acquire));
    drop(retired);
    assert!(finished.load(Ordering::Acquire));
    let replacement = Reservation::acquire_from(&POOL, 32).unwrap();
    drop(replacement);
    drop(held);
    assert_eq!(*POOL.lock().unwrap(), (0, 0));

    let large = Reservation::acquire_from(&POOL, 1024).unwrap();
    let other = Reservation::acquire_from(&POOL, 1024).unwrap();
    assert!(Reservation::acquire_from(&POOL, 32).is_none());
    assert!(Reservation::acquire_from(&POOL, 4096).is_none());
    drop(large);
    drop(other);
    assert_eq!(*POOL.lock().unwrap(), (0, 0));
}

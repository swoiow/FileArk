use super::*;

#[test]
fn the_process_waits_for_every_reference_and_not_for_ever() {
    let _c = crate::com::ComInit::sta();
    let own = hold().expect("SHCreateThreadRef");
    assert_eq!(others(), 1);
    // A shell thread at work: the reference it takes, let go of 300 ms later on its own thread.
    let worker = unsafe { windows::Win32::UI::Shell::SHGetInstanceExplorer() }
        .expect("the reference is set");
    assert_eq!(others(), 2);
    // The shell's reference object is free-threaded (interlocked counts): released on another thread, as the shell does.
    let raw = windows::core::Interface::into_raw(worker) as usize;
    let held = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(300));
        drop(unsafe {
            <IUnknown as windows::core::Interface>::from_raw(raw as *mut std::ffi::c_void)
        });
    });
    let waited = linger(Some(own), Duration::from_secs(10));
    held.join().unwrap();
    assert!(
        waited >= Duration::from_millis(250) && waited < Duration::from_secs(2),
        "{waited:?}"
    );
    assert_eq!(others(), 0);
    // A leaked reference and no window: it leaves after `idle`.
    let own = hold().expect("SHCreateThreadRef");
    let leaked = unsafe { windows::Win32::UI::Shell::SHGetInstanceExplorer() }
        .expect("the reference is set");
    // The windows of tests running beside this one do not count here.
    let waited = linger_while(Some(own), Duration::from_millis(400), || false);
    assert!(
        waited >= Duration::from_millis(400) && waited < Duration::from_secs(2),
        "{waited:?}"
    );
    drop(leaked);
    // A window on screen keeps it: the copy's dialog, gone after 400 ms here.
    let own = hold().expect("SHCreateThreadRef");
    let leaked = unsafe { windows::Win32::UI::Shell::SHGetInstanceExplorer() }
        .expect("the reference is set");
    let start = Instant::now();
    let waited = linger_while(Some(own), Duration::from_millis(200), || {
        start.elapsed() < Duration::from_millis(400)
    });
    assert!(
        waited >= Duration::from_millis(400) && waited < Duration::from_secs(2),
        "{waited:?}"
    );
    drop(leaked);
    // Nothing held: no wait at all.
    assert_eq!(linger(None, Duration::from_secs(10)), Duration::ZERO);
}

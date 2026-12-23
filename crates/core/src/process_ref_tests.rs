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
    let report = linger(Some(own), Duration::from_secs(10), || false);
    let waited = report.elapsed;
    assert_eq!(report.shell_refs_remaining, 0);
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
    let report = linger_while(Some(own), Duration::from_millis(400), || false, || false);
    let waited = report.elapsed;
    assert_eq!(report.shell_refs_remaining, 1);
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
    let waited = linger_while(
        Some(own),
        Duration::from_millis(200),
        || start.elapsed() < Duration::from_millis(400),
        || false,
    )
    .elapsed;
    assert!(
        waited >= Duration::from_millis(400) && waited < Duration::from_secs(2),
        "{waited:?}"
    );
    drop(leaked);
    // Nothing held: no wait at all.
    let report = linger(None, Duration::from_secs(10), || false);
    assert!(report.elapsed < Duration::from_millis(100));
    assert_eq!(report.shell_refs_remaining, 0);

    // A known application job still owns the process even with no shell reference.
    let start = Instant::now();
    let report = linger_while(
        None,
        Duration::from_millis(10),
        || false,
        || start.elapsed() < Duration::from_millis(300),
    );
    assert!(report.elapsed >= Duration::from_millis(300));
    assert_eq!(report.shell_refs_remaining, 0);
}

#[test]
fn only_unknown_invisible_shell_references_expire() {
    let idle = Duration::from_secs(60);
    assert!(!drain_pending(false, 0, Duration::ZERO, idle));
    assert!(!drain_pending(false, 1, idle, idle));
    assert!(drain_pending(
        false,
        1,
        idle - Duration::from_millis(1),
        idle
    ));
    assert!(drain_pending(true, 0, idle * 2, idle));
    assert!(drain_pending(true, 1, idle * 2, idle));
}

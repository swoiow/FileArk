use super::*;

#[test]
fn a_hang_is_reported_once_and_its_end_once() {
    let mut s = Stall::default();
    assert_eq!(s.check(1, TICK, HANG_AFTER), None, "answered");
    for _ in 0..4 {
        assert_eq!(
            s.check(1, TICK, HANG_AFTER),
            None,
            "blocked under the threshold"
        );
    }
    assert_eq!(
        s.check(1, TICK, HANG_AFTER),
        Some(Hang::Started(HANG_AFTER))
    );
    assert_eq!(s.check(1, TICK, HANG_AFTER), None, "reported once");
    assert_eq!(
        s.check(9, TICK, HANG_AFTER),
        Some(Hang::Ended(HANG_AFTER + TICK))
    );
    assert_eq!(s.check(10, TICK, HANG_AFTER), None);
}

#[test]
fn a_short_stall_or_a_system_sleep_is_no_hang() {
    let mut s = Stall::default();
    assert_eq!(
        s.check(0, Duration::from_secs(3600), HANG_AFTER),
        None,
        "one long step counts as two ticks"
    );
    assert_eq!(
        s.check(1, TICK, HANG_AFTER),
        None,
        "answered again: nothing to report"
    );
    assert_eq!(s.blocked, Duration::ZERO);
}

#[test]
fn labels_name_known_and_app_messages() {
    assert_eq!(
        label(WM_COMMAND, 7),
        "WM_COMMAND id 7",
        "the id as CMD_ENTER is written"
    );
    assert_eq!(
        label(WM_COMMAND, 0x0300_0064),
        "WM_COMMAND id 100 code 0x300",
        "EN_CHANGE from ID_ADDR"
    );
    assert_eq!(label(WM_APP + 2, 0), "WM_APP+2 0x0");
    assert_eq!(label(0x1113, 1), "0x1113 0x1");
}

#[test]
fn only_a_new_maximum_counts_as_the_slowest() {
    let before = SLOWEST.load(Relaxed);
    assert!(new_slowest(before + 120));
    assert!(!new_slowest(before + 120), "equal is not slower");
    assert!(!new_slowest(before + 5));
    assert_eq!(SLOWEST.load(Relaxed), before + 120);
}

#[cfg(debug_assertions)]
#[test]
fn only_messages_over_the_budget_are_logged() {
    assert_eq!(
        slow_line(WM_TIMER, 1, SLOW, || unreachable!(), ""),
        None,
        "50 ms is within the budget"
    );
    let line = slow_line(
        WM_TIMER,
        1,
        SLOW + Duration::from_millis(1),
        || "RexplorerMain".into(),
        "",
    );
    assert_eq!(
        line.as_deref(),
        Some("slow: WM_TIMER 0x1 to RexplorerMain took 51 ms")
    );
}

#[cfg(debug_assertions)]
#[test]
fn a_slow_line_names_the_main_windows_messages_and_the_operation() {
    let took = Duration::from_millis(230);
    let line = slow_line(
        crate::WM_ENUM_DONE,
        3,
        took,
        || "RexplorerMain".into(),
        "navigate",
    );
    assert_eq!(
        line.as_deref(),
        Some("slow: WM_APP+1 0x3 = WM_ENUM_DONE to RexplorerMain took 230 ms in navigate")
    );
    // The palette's WM_APP+1 is its own message, not the main window's.
    let line = slow_line(WM_APP + 1, 0, took, || "RexplorerPalette".into(), "");
    assert_eq!(
        line.as_deref(),
        Some("slow: WM_APP+1 0x0 to RexplorerPalette took 230 ms")
    );
    let line = slow_line(WM_COMMAND, 4, took, || "RexplorerMain".into(), "");
    assert_eq!(
        line.as_deref(),
        Some("slow: WM_COMMAND id 4 to RexplorerMain took 230 ms")
    );
}

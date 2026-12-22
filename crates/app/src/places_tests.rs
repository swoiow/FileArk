use super::*;

#[test]
fn this_pc_groups_follow_explorer() {
    const FIXED: u32 = 3;
    const REMOVABLE: u32 = 2;
    assert_eq!(pc_group(Some(FIXED), true, r"C:\"), PcGroup::Devices);
    assert_eq!(pc_group(Some(REMOVABLE), true, r"E:\"), PcGroup::Devices);
    assert_eq!(
        pc_group(Some(DRIVE_REMOTE), true, r"Z:\"),
        PcGroup::NetworkLocations,
        "a mapped drive"
    );
    assert_eq!(
        pc_group(None, false, r"\\?\usb#vid_18d1&pid_4ee1#0123"),
        PcGroup::Devices,
        "a phone"
    );
    assert_eq!(
        pc_group(None, false, "uuid:00000000-0000-0000-0000-000000000000"),
        PcGroup::NetworkLocations,
        "a media server"
    );
    assert_eq!(
        pc_group(None, true, r"\\server\share"),
        PcGroup::NetworkLocations
    );
    assert_eq!(
        pc_group(None, true, r"C:\Users\x\Documents"),
        PcGroup::Folders
    );
    assert_eq!(
        pc_group(None, false, "::{59031a47-3f72-44a7-89c5-5595fe6b30ee}"),
        PcGroup::Devices
    );
}

#[test]
fn drive_roots() {
    assert_eq!(drive_root(r"c:\").as_deref(), Some(r"C:\"));
    assert_eq!(drive_root(r"C:\Windows"), None);
    assert_eq!(drive_root("C:"), None);
    assert_eq!(drive_root("::{20D04FE0-3AEA-1069-A2D8-08002B30309D}"), None);
}

#[test]
fn the_bar_shows_the_used_part_and_goes_red_below_a_tenth_free() {
    let s = |total, free| Space { total, free };
    assert_eq!(used_width(s(0, 0), 100), 0, "no size, no used part");
    assert_eq!(used_width(s(100, 100), 100), 0, "empty");
    assert_eq!(used_width(s(100, 0), 100), 100, "full");
    assert_eq!(used_width(s(100, 75), 200), 50);
    assert_eq!(
        used_width(s(1000, 999), 100),
        0,
        "fraction below one pixel is not exaggerated"
    );
    assert_eq!(used_width(s(100, 99), 100), 1);
    assert_eq!(used_width(s(100, 150), 100), 0, "free beyond total");
    assert!(!is_low(s(0, 0)));
    assert!(!is_low(s(1000, 100)), "10 % exactly is not below");
    assert!(is_low(s(1000, 99)));
    assert!(is_low(s(1000, 0)));
    assert!(!is_low(s(1000, 1000)));
}

#[test]
fn a_run_starts_when_none_runs_and_one_is_due() {
    let t0 = Instant::now();
    let later = |s| t0 + Duration::from_secs(s);
    assert!(may_start(false, None, t0, false), "the first time");
    assert!(
        !may_start(true, None, t0, true),
        "one at a time, even for F5"
    );
    assert!(
        !may_start(false, Some(t0), later(60), false),
        "60 s exactly is not more"
    );
    assert!(may_start(false, Some(t0), later(61), false));
    assert!(may_start(false, Some(t0), later(1), true), "F5");
}

#[test]
fn the_free_space_line_uses_the_shells_sizes() {
    let line = space_line(Space {
        total: 500 << 30,
        free: 100 << 30,
    });
    assert!(
        line.contains("100") && line.contains("500") && line.contains("GB"),
        "{line}"
    );
}

#[test]
fn capacity_levels_are_exact_at_boundaries() {
    use crate::theme::CapacityLevel::*;
    let s = |total, free| Space { total, free };
    assert_eq!(capacity_level(s(0, 0)), Normal);
    assert_eq!(capacity_level(s(1000, 200)), Normal);
    assert_eq!(capacity_level(s(1000, 199)), Warning);
    assert_eq!(capacity_level(s(1000, 100)), Warning);
    assert_eq!(capacity_level(s(1000, 99)), Critical);
}

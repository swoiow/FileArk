use super::*;

#[test]
fn drive_roots_and_safe_spellings_have_one_owner() {
    assert!(same_directory(r"C:\", "c:/"));
    assert!(same_directory(r"C:\Users\Destiny\", r"c:\Users\Destiny"));
    assert!(same_directory(r"\\server\share\", r"\\server\share"));
    assert!(same_directory(
        "shell:MyComputerFolder",
        "::{20D04FE0-3AEA-1069-A2D8-08002B30309D}"
    ));
    assert!(same_directory(
        "shell:::{F874310E-B6B7-47DC-BC84-B9E6B38F5903}",
        "::{f874310e-b6b7-47dc-bc84-b9e6b38f5903}"
    ));
}

#[test]
fn uncertain_aliases_and_case_sensitive_twins_wait_for_shell_identity() {
    for spelling in [
        r"C:\Users\DESTIN~1",
        r"C:\Users\destiny",
        "C:\\Users\\Destiny.",
        "C:\\Users\\Destiny ",
        r"\\?\C:\Users\Destiny",
        r"C:\Users\.\Destiny",
        r"C:Users\Destiny",
        "",
        "sftp://host/dir",
    ] {
        assert!(!same_directory(r"C:\Users\Destiny", spelling), "{spelling}");
    }
}

#[test]
fn restored_duplicate_roots_map_active_and_partner_without_shifting() {
    let (tabs, indexes) = restore_plan(vec![
        r"C:\".into(),
        r"c:/".into(),
        r"D:\".into(),
        "shell:Desktop".into(),
        "::{B4BFCC3A-DB2C-424C-BFFB-7FE99A87C641}".into(),
        "sftp://host/dir".into(),
        "sftp://host/dir".into(),
    ]);
    assert_eq!(tabs.len(), 5);
    assert_eq!(indexes, [0, 0, 1, 2, 2, 3, 4]);
}

#[test]
fn committed_owner_wins_over_pending_and_search_has_no_claim() {
    let pending = Claim {
        pending: true,
        ..Default::default()
    };
    let settled = Claim {
        current: true,
        ..Default::default()
    };
    let leaving = Claim {
        departing: true,
        ..settled
    };
    let none = Claim::default(); // a Search/Usage tab rooted in this folder
    assert_eq!(
        choose_owner([none, pending, settled], None),
        Some((2, false))
    );
    assert_eq!(
        choose_owner([none, pending, leaving], None),
        Some((2, true))
    );
    assert_eq!(
        choose_owner([none, pending, settled], Some(2)),
        Some((1, false))
    );
    assert_eq!(choose_owner([none, pending], Some(1)), None);
    assert_eq!(choose_owner([none], None), None);
}

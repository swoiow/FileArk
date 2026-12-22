use super::*;

#[test]
fn only_shell_folders_other_than_home_and_ftp_get_an_entry() {
    assert!(has_entry(true, false, r"C:\Users"));
    assert!(
        has_entry(true, false, "::{20D04FE0-3AEA-1069-A2D8-08002B30309D}"),
        "This PC"
    );
    assert!(!has_entry(true, true, nav::HOME), "Home");
    assert!(!has_entry(true, false, "ftp://example.org/pub"));
    // Search results, an archive opened inside the app, the embedded view, no place yet.
    assert!(!has_entry(false, false, r"C:\Users"));
}

#[test]
fn only_menus_accelerators_and_toolbars_send_commands() {
    use super::*;
    assert!(is_command(0, None));
    assert!(is_command(1, None));
    assert!(
        is_command(0, Some(ID_NAV))
            && is_command(0, Some(ID_TOOLS))
            && is_command(0, Some(ID_CMDBAR))
    );
    // The label edit (id 1): EN_UPDATE 0x400, EN_CHANGE 0x300, EN_SETFOCUS 0x100, EN_KILLFOCUS 0x200.
    for code in [0x100, 0x200, 0x300, 0x400] {
        assert!(!is_command(code, Some(1)));
    }
    assert!(!is_command(0, Some(1)));
    assert!(!is_command(0x300, Some(ID_NAV)));
}

#[test]
fn address_enter_refreshes_only_the_place_shown() {
    use super::address_refreshes;
    assert!(address_refreshes("C:\\a", "C:\\a", false));
    assert!(address_refreshes("  ", "C:\\a", true));
    assert!(!address_refreshes("C:\\a", "C:\\a", true));
    assert!(!address_refreshes("C:\\b", "C:\\a", false));
}

#[test]
fn system_language_is_a_locale_name() {
    let l = super::system_language();
    assert!(!l.is_empty() && l.is_ascii() && l.contains('-'), "{l}");
}

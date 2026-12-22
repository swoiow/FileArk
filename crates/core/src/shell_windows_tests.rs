use super::*;

#[test]
fn an_entry_is_made_moved_and_revoked_only_when_the_place_changes() {
    let (a, b) = ([1u8, 2, 0, 0].as_slice(), [3u8, 4, 0, 0].as_slice());
    assert_eq!(step(None, None), Step::Keep);
    assert_eq!(step(None, Some(a)), Step::Register);
    assert_eq!(
        step(Some(a), Some(a)),
        Step::Keep,
        "a reload or a tab at the same folder"
    );
    assert_eq!(step(Some(a), Some(b)), Step::Navigate);
    assert_eq!(
        step(Some(a), None),
        Step::Revoke,
        "Home, results, an archive, or no longer the folder handler"
    );
}

#[test]
fn only_a_single_id_is_taken_as_an_item() {
    let _c = ComInit::sta();
    let parse = |s: &str| {
        let w = windows::core::HSTRING::from(s);
        let mut p = std::ptr::null_mut();
        unsafe {
            windows::Win32::UI::Shell::SHParseDisplayName(PCWSTR(w.as_ptr()), None, &mut p, 0, None)
        }
        .unwrap();
        unsafe { Pidl::from_raw(p) }
    };
    let windir = std::env::var("WINDIR").unwrap();
    // An absolute PIDL of C:\Windows has several IDs; its last one alone is one.
    let abs = parse(&windir);
    assert!(!is_one_id(abs.as_ptr()));
    assert!(is_one_id(unsafe { ILFindLastID(abs.as_ptr()) }));
    let empty = [0u8; 2];
    assert!(!is_one_id(empty.as_ptr() as *const ITEMIDLIST));
}

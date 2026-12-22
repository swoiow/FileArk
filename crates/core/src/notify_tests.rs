use windows::Win32::UI::Shell::SHParseDisplayName;
use windows::core::HSTRING;

use super::*;
use crate::com::ComInit;

fn pidl(path: &std::path::Path) -> Pidl {
    let mut p = std::ptr::null_mut();
    unsafe { SHParseDisplayName(&HSTRING::from(path.as_os_str()), None, &mut p, 0, None) }.unwrap();
    unsafe { Pidl::from_raw(p) }
}

#[test]
fn a_watch_concerns_its_folder_and_the_items_directly_in_it() {
    let _com = ComInit::sta();
    let dir = std::env::temp_dir().join(format!("rexplorer-notify-{}", std::process::id()));
    std::fs::create_dir_all(dir.join("sub")).unwrap();
    std::fs::write(dir.join("a.txt"), b"x").unwrap();
    std::fs::write(dir.join("sub").join("b.txt"), b"x").unwrap();
    let w = ChangeWatch {
        id: 0,
        folder: pidl(&dir),
        gone: 0,
    };
    assert!(w.is_on(&pidl(&dir)) && !w.is_on(&pidl(&dir.join("sub"))));
    assert!(
        w.concerns(&pidl(&dir))
            && w.concerns(&pidl(&dir.join("a.txt")))
            && w.concerns(&pidl(&dir.join("sub")))
    );
    assert!(
        !w.concerns(&pidl(&dir.join("sub").join("b.txt"))),
        "grandchildren are another folder's"
    );
    assert!(!w.concerns(&pidl(dir.parent().unwrap())));
    let _ = std::fs::remove_dir_all(&dir);
}

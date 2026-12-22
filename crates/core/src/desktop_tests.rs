use super::*;

#[test]
fn only_the_shells_own_list_is_the_desktop() {
    let real = ["SysListView32", "SHELLDLL_DefView", "Progman"];
    assert!(is_shell_desktop_list(real, [7, 7, 7], 7));
    assert!(is_shell_desktop_list(
        ["SysListView32", "SHELLDLL_DefView", "WorkerW"],
        [7, 7, 7],
        7
    ));
    // The same class chain built by another program, or a list of its own planted inside the shell's view.
    assert!(!is_shell_desktop_list(real, [9, 9, 9], 7));
    assert!(!is_shell_desktop_list(real, [9, 7, 7], 7));
    assert!(!is_shell_desktop_list(real, [7, 7, 9], 7));
    // No shell window: nothing is the desktop.
    assert!(!is_shell_desktop_list(real, [0, 0, 0], 0));
    assert!(!is_shell_desktop_list(
        ["SysListView32", "SHELLDLL_DefView", "CabinetWClass"],
        [7, 7, 7],
        7
    ));
    assert!(!is_shell_desktop_list(
        ["SysTreeView32", "SHELLDLL_DefView", "Progman"],
        [7, 7, 7],
        7
    ));
}

#[test]
fn a_forged_class_chain_is_refused_live() {
    // Windows of this process with the desktop's class names: the chain matches, the owner does not. The host is
    // message-only and nothing is shown, so no other program (FindWindow, EnumWindows, a click) can come upon them.
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW,
        DefWindowProcW,
        DestroyWindow,
        HWND_MESSAGE,
        RegisterClassW,
        WINDOW_EX_STYLE,
        WINDOW_STYLE,
        WNDCLASSW,
        WS_CHILD,
    };
    use windows::core::{PCWSTR, w};
    unsafe extern "system" fn proc(
        h: HWND,
        m: u32,
        w: WPARAM,
        l: LPARAM,
    ) -> windows::Win32::Foundation::LRESULT {
        unsafe { DefWindowProcW(h, m, w, l) }
    }
    let make = |class: PCWSTR, parent: HWND, style: WINDOW_STYLE| unsafe {
        RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(proc),
            lpszClassName: class,
            ..Default::default()
        });
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            class,
            None,
            style,
            0,
            0,
            1,
            1,
            Some(parent),
            None,
            None,
            None,
        )
        .unwrap()
    };
    let host = make(w!("Progman"), HWND_MESSAGE, WINDOW_STYLE(0));
    let view = make(w!("SHELLDLL_DefView"), host, WS_CHILD);
    let list = make(w!("SysListView32"), view, WS_CHILD);
    let (classes, owners) = chain(list).unwrap();
    let me = std::process::id();
    assert!(
        is_shell_desktop_list(classes.each_ref().map(String::as_str), owners, me),
        "{classes:?} {owners:?}"
    );
    assert!(!is_desktop_list(list));
    unsafe { DestroyWindow(host).unwrap() };
}

#[test]
fn selections_compare_as_sets_of_paths() {
    let v = |s: &[&str]| s.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    assert!(same_items(
        &v(&[r"C:\Users\me\Desktop\a.txt", r"C:\Users\me\Desktop\B"]),
        &v(&[r"c:\users\me\desktop\b", r"C:\Users\me\Desktop\a.txt"])
    ));
    assert!(same_items(&[], &[]));
    assert!(!same_items(&v(&[r"C:\d\a.txt"]), &v(&[r"C:\d\b.txt"])));
    assert!(!same_items(
        &v(&[r"C:\d\a.txt", r"C:\d\b.txt"]),
        &v(&[r"C:\d\a.txt"])
    ));
    assert!(!same_items(
        &v(&[r"C:\d\a.txt", r"C:\d\a.txt"]),
        &v(&[r"C:\d\a.txt", r"C:\d\b.txt"])
    ));
}

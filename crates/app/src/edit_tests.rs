use super::*;

fn u(s: &str) -> Vec<u16> {
    s.encode_utf16().collect()
}

#[test]
fn ctrl_backspace_deletes_a_word_in_a_real_edit() {
    unsafe {
        let parent = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("STATIC"),
            PCWSTR::null(),
            WS_OVERLAPPEDWINDOW,
            0,
            0,
            200,
            100,
            None,
            None,
            None,
            None,
        )
        .unwrap();
        let edit = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            WC_EDITW,
            PCWSTR::null(),
            WS_CHILD,
            0,
            0,
            100,
            20,
            Some(parent),
            None,
            None,
            None,
        )
        .unwrap();
        attach(edit);
        let text = HSTRING::from(r"C:\x y");
        SendMessageW(edit, WM_SETTEXT, None, Some(LPARAM(text.as_ptr() as isize)));
        SendMessageW(edit, EM_SETSEL, Some(WPARAM(6)), Some(LPARAM(6)));
        SendMessageW(edit, WM_CHAR, Some(WPARAM(0x7F)), None);
        let mut buf = [0u16; 32];
        let n = SendMessageW(
            edit,
            WM_GETTEXT,
            Some(WPARAM(buf.len())),
            Some(LPARAM(buf.as_mut_ptr() as isize)),
        )
        .0 as usize;
        assert_eq!(String::from_utf16_lossy(&buf[..n]), r"C:\x ");
        let _ = DestroyWindow(parent);
    }
}

#[test]
fn back_by_word() {
    let t = u("foo bar baz");
    assert_eq!(prev_boundary(&t, 11), 8);
    assert_eq!(prev_boundary(&t, 8), 4);
    assert_eq!(prev_boundary(&t, 4), 0);
    assert_eq!(prev_boundary(&t, 0), 0);
    assert_eq!(prev_boundary(&u("a.b"), 3), 2);
    assert_eq!(prev_boundary(&u("a..."), 4), 1);
    assert_eq!(prev_boundary(&u("  "), 2), 0);
}

#[test]
fn forward_by_word() {
    let t = u("foo bar baz");
    assert_eq!(next_boundary(&t, 0), 4);
    assert_eq!(next_boundary(&t, 5), 8);
    assert_eq!(next_boundary(&t, 8), 11);
    assert_eq!(next_boundary(&t, 11), 11);
    assert_eq!(next_boundary(&u("a.b"), 0), 1);
    assert_eq!(next_boundary(&u("a  "), 1), 3);
}

use super::*;

#[test]
fn command_ids_clear_of_control_ids() {
    // WM_COMMAND hands these ids to their control's branch (main.rs), so such a command would never run.
    let controls = [ID_ADDR, ID_STATUS, ID_SEARCH].map(|i| i as u16);
    let clash: Vec<_> = NAMES.iter().filter(|(_, c)| controls.contains(c)).collect();
    assert!(clash.is_empty(), "{clash:?}");
}

#[test]
fn chords() {
    assert_eq!(
        parse_chord("Ctrl+Shift+X"),
        Some((FCONTROL.0 | FSHIFT.0, VK_X))
    );
    assert_eq!(parse_chord("f5"), Some((0, VK_F5)));
    assert_eq!(parse_chord(" Alt + Left "), Some((FALT.0, VK_LEFT)));
    assert_eq!(parse_chord("Ctrl+`"), Some((FCONTROL.0, VK_OEM_3)));
    assert_eq!(parse_chord("F24"), Some((0, VIRTUAL_KEY(VK_F1.0 + 23))));
    assert_eq!(parse_chord("Alt+A"), Some((FALT.0, VK_A)));
    for bad in [
        "", "Ctrl+", "Win+X", "Ctrl+F25", "F0", "Ctrl+Foo", "X+Ctrl", "a", "Shift+A", "`",
        "Shift+`",
    ] {
        assert_eq!(parse_chord(bad), None, "{bad}");
    }
}

#[test]
fn overrides_replace_only_that_command() {
    let defaults = ACCELS.to_vec();
    assert_eq!(apply(&defaults, &[]).len(), defaults.len());
    let t = apply(
        &defaults,
        &[
            ("cmd.new_tab".into(), "Ctrl+Y".into()),
            ("cmd.refresh".into(), "junk".into()),
            ("cmd.bogus".into(), "F1".into()),
        ],
    );
    let of = |cmd: u16| {
        t.iter()
            .filter(|a| a.cmd == cmd)
            .map(|a| (a.fVirt.0, a.key))
            .collect::<Vec<_>>()
    };
    assert_eq!(of(CMD_NEW_TAB), vec![(FVIRTKEY.0 | FCONTROL.0, VK_Y.0)]);
    assert_eq!(
        of(CMD_REFRESH).len(),
        2,
        "invalid entry keeps F5 and Ctrl+R"
    );
    assert_eq!(of(CMD_CLOSE_TAB).len(), 1);
    let t = apply(
        &defaults,
        &[("cmd.address".into(), "Ctrl+L, Alt+D, nope".into())],
    );
    assert_eq!(t.iter().filter(|a| a.cmd == CMD_ADDRESS).count(), 2);
}

#[test]
fn explorer_view_chords() {
    let t = apply(&ACCELS, &[]);
    let want = [
        CMD_VIEW_XL,
        CMD_VIEW1 + 1,
        CMD_VIEW_MEDIUM,
        CMD_VIEW_SMALL,
        CMD_VIEW_LIST,
        CMD_VIEW1,
        CMD_VIEW_TILES,
        CMD_VIEW_CONTENT,
    ];
    for (i, cmd) in want.into_iter().enumerate() {
        let key = VK_1.0 + i as u16;
        let on: Vec<u16> = t
            .iter()
            .filter(|a| a.fVirt.0 == FVIRTKEY.0 | FCONTROL.0 | FSHIFT.0 && a.key == key)
            .map(|a| a.cmd)
            .collect();
        assert_eq!(on, [cmd], "Ctrl+Shift+{}", i + 1);
    }
    assert!(
        !t.iter().any(|a| a.cmd == CMD_VIEW1 + 2),
        "Thumbnails has no default chord"
    );
    let t = apply(&ACCELS, &[("cmd.view_small".into(), "Ctrl+Alt+S".into())]);
    assert_eq!(t.iter().filter(|a| a.cmd == CMD_VIEW_SMALL).count(), 1);
}

#[test]
fn new_view_commands_are_rebindable() {
    let of = |t: &[ACCEL], cmd: u16| {
        t.iter()
            .filter(|a| a.cmd == cmd)
            .map(|a| (a.fVirt.0, a.key))
            .collect::<Vec<_>>()
    };
    let t = apply(&ACCELS, &[("cmd.view_tiles".into(), "Ctrl+Alt+T".into())]);
    assert_eq!(
        of(&t, CMD_VIEW_TILES),
        [(FVIRTKEY.0 | FCONTROL.0 | FALT.0, VK_T.0)]
    );
    assert!(
        !t.iter()
            .any(|a| a.fVirt.0 == FVIRTKEY.0 | FCONTROL.0 | FSHIFT.0 && a.key == VK_7.0)
    );
    let t = apply(
        &ACCELS,
        &[("cmd.view_thumbnails".into(), "Ctrl+Shift+3".into())],
    );
    assert_eq!(
        of(&t, CMD_VIEW1 + 2),
        [(FVIRTKEY.0 | FCONTROL.0 | FSHIFT.0, VK_3.0)]
    );
    assert!(of(&t, CMD_VIEW_MEDIUM).is_empty());
    for (name, cmd) in [("cmd.view_list", CMD_VIEW_LIST), ("cmd.view_content", CMD_VIEW_CONTENT)] {
        let t = apply(&ACCELS, &[(name.into(), "Ctrl+Alt+K".into())]);
        assert_eq!(
            of(&t, cmd),
            [(FVIRTKEY.0 | FCONTROL.0 | FALT.0, VK_K.0)],
            "{name}"
        );
    }
}

#[test]
fn details_pane_chord() {
    let t = apply(&ACCELS, &[]);
    let has = |flags: u8, key: VIRTUAL_KEY, cmd: u16| {
        t.iter()
            .any(|a| a.fVirt.0 == FVIRTKEY.0 | flags && a.key == key.0 && a.cmd == cmd)
    };
    assert!(has(FALT.0 | FSHIFT.0, VK_P, CMD_TOGGLE_DETAILS));
    assert!(has(FALT.0, VK_P, CMD_TOGGLE_PREVIEW));
    let t = apply(
        &ACCELS,
        &[("cmd.toggle_details".into(), "Ctrl+Alt+D".into())],
    );
    let d: Vec<_> = t
        .iter()
        .filter(|a| a.cmd == CMD_TOGGLE_DETAILS)
        .map(|a| (a.fVirt.0, a.key))
        .collect();
    assert_eq!(d, vec![(FVIRTKEY.0 | FCONTROL.0 | FALT.0, VK_D.0)]);
}

#[test]
fn batch_c_chords() {
    let t = apply(&ACCELS, &[]);
    let has = |flags: u8, key: VIRTUAL_KEY, cmd: u16| {
        t.iter()
            .any(|a| a.fVirt.0 == FVIRTKEY.0 | flags && a.key == key.0 && a.cmd == cmd)
    };
    assert!(has(FCONTROL.0 | FSHIFT.0, VK_C, CMD_COPY_PATH));
    assert!(has(FCONTROL.0, VK_ADD, CMD_FIT_COLUMNS));
    assert!(has(0, VK_TAB, CMD_FOCUS_NEXT) && has(FSHIFT.0, VK_TAB, CMD_FOCUS_PREV));
    assert!(
        has(0, VK_F6, CMD_FOCUS_NEXT) && has(FSHIFT.0, VK_F6, CMD_FOCUS_PREV),
        "F6 stays"
    );
    assert!(
        !t.iter().any(|a| a.fVirt.0 == FVIRTKEY.0 | FCONTROL.0 && a.key == VK_C.0),
        "plain Ctrl+C is the list's own key"
    );
    let t = apply(&ACCELS, &[("cmd.copy_path".into(), "Alt+C".into())]);
    let c: Vec<_> = t
        .iter()
        .filter(|a| a.cmd == CMD_COPY_PATH)
        .map(|a| (a.fVirt.0, a.key))
        .collect();
    assert_eq!(c, vec![(FVIRTKEY.0 | FALT.0, VK_C.0)]);
    let t = apply(&ACCELS, &[("cmd.fit_columns".into(), "Alt+F".into())]);
    assert_eq!(t.iter().filter(|a| a.cmd == CMD_FIT_COLUMNS).count(), 1);
}

#[test]
fn rename_edits_keep_tab() {
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW,
        DestroyWindow,
        MSG,
        WINDOW_EX_STYLE,
        WM_KEYDOWN,
        WS_CHILD,
        WS_OVERLAPPEDWINDOW,
    };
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
            w!("EDIT"),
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
        let msg = |hwnd, vk: VIRTUAL_KEY| MSG {
            hwnd,
            message: WM_KEYDOWN,
            wParam: WPARAM(vk.0 as usize),
            ..Default::default()
        };
        assert!(
            crate::edit_keeps_tab(&msg(edit, VK_TAB)),
            "a rename edit in the tree or the embedded view commits on Tab"
        );
        assert!(!crate::edit_keeps_tab(&msg(edit, VK_F5)));
        assert!(
            !crate::edit_keeps_tab(&msg(parent, VK_TAB)),
            "Tab moves on from the panes themselves"
        );
        let _ = DestroyWindow(parent);
    }
}

#[test]
fn no_duplicate_default_chords() {
    for (i, a) in ACCELS.iter().enumerate() {
        assert!(
            !ACCELS[..i].iter().any(|b| b.fVirt == a.fVirt && b.key == a.key),
            "chord of command {} repeats",
            a.cmd
        );
    }
}

#[test]
fn undo_redo_chords() {
    let t = apply(&ACCELS, &[]);
    let has = |key: VIRTUAL_KEY, cmd: u16| {
        t.iter()
            .any(|a| a.fVirt.0 == FVIRTKEY.0 | FCONTROL.0 && a.key == key.0 && a.cmd == cmd)
    };
    assert!(has(VK_Z, CMD_UNDO) && has(VK_Y, CMD_REDO));
    let t = apply(&ACCELS, &[("cmd.undo".into(), "Alt+Z".into())]);
    let u: Vec<_> = t.iter().filter(|a| a.cmd == CMD_UNDO).map(|a| (a.fVirt.0, a.key)).collect();
    assert_eq!(u, vec![(FVIRTKEY.0 | FALT.0, VK_Z.0)]);
}

#[test]
fn f4_opens_the_address_history() {
    let t = apply(&ACCELS, &[]);
    let on_f4: Vec<u16> = t
        .iter()
        .filter(|a| a.fVirt.0 == FVIRTKEY.0 && a.key == VK_F4.0)
        .map(|a| a.cmd)
        .collect();
    assert_eq!(on_f4, [CMD_ADDRESS_HISTORY]);
    let t = apply(&ACCELS, &[("cmd.address_history".into(), "Alt+H".into())]);
    assert_eq!(
        t.iter()
            .filter(|a| a.cmd == CMD_ADDRESS_HISTORY)
            .map(|a| (a.fVirt.0, a.key))
            .collect::<Vec<_>>(),
        [(FVIRTKEY.0 | FALT.0, VK_H.0)]
    );
}

#[test]
fn user_chord_wins_over_a_default() {
    let t = apply(&ACCELS, &[("cmd.new_tab".into(), "Ctrl+Y".into())]);
    assert!(
        !t.iter()
            .any(|a| a.cmd == CMD_REDO && a.key == VK_Y.0 && a.fVirt.0 == FVIRTKEY.0 | FCONTROL.0)
    );
    let y: Vec<_> = t
        .iter()
        .filter(|a| a.key == VK_Y.0 && a.fVirt.0 == FVIRTKEY.0 | FCONTROL.0)
        .collect();
    assert_eq!(y.len(), 1);
    assert_eq!(y[0].cmd, CMD_NEW_TAB);
}

use super::*;

fn get<'a>(m: &'a [(&'static str, String)], k: &str) -> Option<&'a str> {
    m.iter().find(|(x, _)| *x == k).map(|(_, v)| v.as_str())
}

#[test]
fn hidden_and_extensions() {
    let m = map(&Raw {
        hidden: Some(1),
        hide_file_ext: Some(0),
        ..Default::default()
    });
    assert_eq!(
        (get(&m, "show_hidden"), get(&m, "show_extensions")),
        (Some("true"), Some("true"))
    );
    let m = map(&Raw {
        hidden: Some(2),
        hide_file_ext: Some(1),
        ..Default::default()
    });
    assert_eq!(
        (get(&m, "show_hidden"), get(&m, "show_extensions")),
        (Some("false"), Some("false"))
    );
    assert_eq!(
        map(&Raw {
            hidden: Some(7),
            hide_file_ext: Some(9),
            ..Default::default()
        }),
        []
    );
}

#[test]
fn launch_to() {
    let s = |v| {
        map(&Raw {
            launch_to: Some(v),
            ..Default::default()
        })
    };
    assert_eq!(get(&s(1), "start"), Some("shell:MyComputerFolder"));
    assert_eq!(get(&s(2), "start"), Some(HOME_START));
    assert_eq!(get(&s(3), "start"), Some("shell:Downloads"));
    assert_eq!(get(&s(4), "start"), None);
}

#[test]
fn toggles_and_missing() {
    assert_eq!(map(&Raw::default()), []);
    let m = map(&Raw {
        show_status_bar: Some(0),
        show_preview_handlers: Some(1),
        auto_check_select: Some(1),
        show_recent: Some(0),
        show_frequent: Some(1),
        show_cloud_files: Some(0),
        ..Default::default()
    });
    assert_eq!(get(&m, "show_status"), Some("false"));
    assert_eq!(get(&m, "preview_handlers"), Some("true"));
    assert_eq!(get(&m, "item_checkboxes"), Some("true"));
    assert_eq!(
        (get(&m, "show_recent"), get(&m, "show_frequent")),
        (Some("false"), Some("true"))
    );
    assert_eq!(get(&m, "show_cloud_files"), Some("false"));
    assert_eq!(
        get(
            &map(&Raw {
                show_cloud_files: Some(1),
                ..Default::default()
            }),
            "show_cloud_files"
        ),
        Some("true")
    );
}

#[test]
fn view_options_map_from_explorer_values() {
    let m = map(&Raw {
        show_super_hidden: Some(1),
        use_compact_mode: Some(1),
        icons_only: Some(0),
        show_info_tip: Some(0),
        full_path: Some(1),
        ..Default::default()
    });
    let keys = [
        "show_protected",
        "compact_view",
        "never_thumbnails",
        "item_tips",
        "full_path_title",
    ];
    assert_eq!(
        keys.map(|k| get(&m, k)),
        [Some("true"), Some("true"), Some("false"), Some("false"), Some("true")]
    );
}

#[test]
fn shell_state_click_mode() {
    let mut st = vec![0x24, 0, 0, 0, 0x37, 0x28, 0, 0];
    st.resize(36, 0);
    assert_eq!(
        get(
            &map(&Raw {
                shell_state: Some(st.clone()),
                ..Default::default()
            }),
            "single_click"
        ),
        Some("false")
    );
    st[4] &= !0x20;
    assert_eq!(
        get(
            &map(&Raw {
                shell_state: Some(st),
                ..Default::default()
            }),
            "single_click"
        ),
        Some("true")
    );
    for bad in [vec![], vec![1, 2, 3], vec![0x24, 0, 0, 0, 0x37], vec![4, 0, 0, 0, 0, 0, 0, 0]] {
        assert_eq!(
            get(
                &map(&Raw {
                    shell_state: Some(bad),
                    ..Default::default()
                }),
                "single_click"
            ),
            None
        );
    }
}

#[test]
fn decide_keeps_changed_keys_unless_overwrite() {
    let mut p = Profile::default_profile();
    p.show_status = false; // hand-changed
    let m = vec![
        ("show_hidden", "true".to_string()),
        ("show_status", "true".to_string()),
        ("show_extensions", "true".to_string()),
    ];
    let (w, s) = decide(&p, m.clone(), false);
    assert_eq!(w, [("show_hidden", "true".to_string())]);
    assert_eq!(
        s.iter().map(|x| x.0).collect::<Vec<_>>(),
        ["show_status", "show_extensions"]
    );
    let (w, _) = decide(&p, m, true);
    assert_eq!(
        w.iter().map(|x| x.0).collect::<Vec<_>>(),
        ["show_hidden", "show_status"]
    );
}

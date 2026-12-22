use super::*;

#[test]
fn layout_keeps_the_rows_apart_at_any_scale() {
    for dpi in [96, 144, 216] {
        let l = layout(CLIENT.0 * dpi / 96, CLIENT.1 * dpi / 96, dpi);
        let bottom = |r: Rc4| r.1 + r.3;
        assert!(
            l.directions[0].1 >= bottom(l.label)
                && l.content.1 >= bottom(l.directions[2])
                && l.list.1 >= bottom(l.content),
            "{dpi}"
        );
        assert!(
            l.status.1 >= bottom(l.list)
                && l.ok.1 >= bottom(l.status)
                && l.ok.0 + l.ok.2 <= l.cancel.0,
            "{dpi}"
        );
    }
    assert!(
        layout(CLIENT.0, 300, 96).list.3 >= 96,
        "too short a window keeps a few rows (it scrolls then)"
    );
}

#[test]
fn rows_are_the_steps_then_what_is_skipped_and_why() {
    let p = Plan {
        steps: vec![
            Step::Copy {
                from: "C:\\a\\x.txt".into(),
                into: "C:\\b".into(),
            },
            Step::Replace {
                from: "C:\\a\\y.txt".into(),
                old: "C:\\b\\y.txt".into(),
                into: "C:\\b".into(),
            },
        ],
        skipped: vec![("sub\\z.txt".into(), Pair::Clash)],
        unread: vec![("locked".into(), "denied".into())],
        bytes: 2048,
    };
    assert_eq!(rows(&p), 4);
    assert_eq!(
        (cell(&p, 0, 0), cell(&p, 0, 1)),
        (tr("dlg.sync.copy").to_string(), "x.txt".to_string())
    );
    assert_eq!(cell(&p, 1, 0), tr("dlg.sync.replace"));
    assert!(cell(&p, 1, 2).contains("C:\\a") && cell(&p, 1, 2).contains("C:\\b"));
    assert_eq!(
        (cell(&p, 2, 0), cell(&p, 2, 1), cell(&p, 2, 2)),
        (
            tr("dlg.sync.skip").to_string(),
            "sub\\z.txt".to_string(),
            tr("dlg.sync.skip.clash").to_string()
        )
    );
    assert_eq!(cell(&p, 3, 1), "locked");
    assert_eq!(cell(&p, 4, 1), "");
    assert_eq!(
        (
            leaf("C:\\a\\Photos"),
            leaf("C:\\"),
            leaf("\\\\srv\\share\\x\\")
        ),
        ("Photos", "C:\\", "x")
    );
}

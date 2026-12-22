use super::*;

#[test]
fn layout_keeps_the_rows_apart_at_any_scale() {
    for dpi in [96, 144, 216] {
        let l = layout(CLIENT.0 * dpi / 96, CLIENT.1 * dpi / 96, dpi);
        let bottom = |r: Rc4| r.1 + r.3;
        let right = |r: Rc4| r.0 + r.2;
        // The number row: field, label, field, label, field, left to right without overlap.
        let row = [l.fields[1], l.labels[2], l.fields[2], l.labels[3], l.fields[3]];
        assert!(
            row.windows(2).all(|p| right(p[0]) <= p[1].0),
            "{dpi}: {row:?}"
        );
        assert!(right(l.fields[3]) <= CLIENT.0 * dpi / 96, "{dpi}");
        assert!(
            l.list.1 >= bottom(l.cases[0])
                && l.status.1 >= bottom(l.list)
                && l.ok.1 >= bottom(l.status),
            "{dpi}"
        );
        assert!(right(l.ok) <= l.cancel.0, "OK left of Cancel");
    }
    // Too short a window: the list keeps a few rows (the window scrolls then).
    assert!(layout(CLIENT.0, 200, 96).list.3 >= 96);
}

#[test]
fn status_line_names_the_first_problem() {
    let items: Vec<Item> = ["C:\\d\\a.txt", "C:\\d\\b.txt"]
        .iter()
        .map(|p| Item {
            path: p.to_string(),
            ..Default::default()
        })
        .collect();
    let dup = rename::preview(
        &items,
        &Rules {
            pattern: "x".into(),
            ..Default::default()
        },
        &HashMap::new(),
    );
    assert!(status_line(&items, &dup).contains("a.txt"));
    let bad = rename::preview(
        &items,
        &Rules {
            find: "(".into(),
            regex: true,
            ..Default::default()
        },
        &HashMap::new(),
    );
    assert!(bad.bad_regex.is_some() && !status_line(&items, &bad).is_empty());
}

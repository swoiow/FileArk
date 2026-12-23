use super::*;

fn item(path: &str, tags: &[&str], note: &str) -> Item {
    (
        path.to_string(),
        tags.iter().map(|t| t.to_string()).collect(),
        note.to_string(),
    )
}

fn sets(r: Result<Vec<Change>, String>) -> Vec<(String, Vec<String>, String)> {
    r.unwrap()
        .into_iter()
        .map(|c| match c {
            Change::Set { path, tags, note } => (path, tags, note),
            Change::Move { .. } | Change::SetColor { .. } => panic!("not a text change"),
        })
        .collect()
}

#[test]
fn one_item_takes_the_tags_and_note_typed() {
    let one = [item("C:\\a.txt", &["old"], "n")];
    assert_eq!(
        sets(plan(
            &one,
            &common_tags(&one),
            " work, two words ",
            "line 1\r\nline 2"
        )),
        [(
            "C:\\a.txt".into(),
            vec!["work".into(), "two words".into()],
            "line 1\nline 2".into()
        )]
    );
    assert!(
        sets(plan(&one, &common_tags(&one), "old", "n")).is_empty(),
        "nothing changed"
    );
    assert!(plan(&one, &[], &"x".repeat(33), "").is_err());
    assert!(plan(&one, &[], "a", &"n".repeat(2001)).is_err());
    assert_eq!(
        sets(plan(&one, &[], "", "")),
        [("C:\\a.txt".into(), vec![], String::new())],
        "both emptied: forgotten"
    );
}

#[test]
fn several_items_get_tags_added_and_removed_and_keep_their_notes() {
    let items = [item("C:\\a", &["Work", "a-only"], "note a"), item("C:\\b", &["work", "x"], "")];
    let common = common_tags(&items);
    assert_eq!(common, ["Work"]);
    // "Work" taken out, "new" typed: off both, on both; the rest and the notes stay.
    assert_eq!(
        sets(plan(&items, &common, "new", "ignored")),
        [
            (
                "C:\\a".into(),
                vec!["a-only".into(), "new".into()],
                "note a".into()
            ),
            (
                "C:\\b".into(),
                vec!["x".into(), "new".into()],
                String::new()
            )
        ]
    );
    assert!(
        sets(plan(&items, &common, "WORK", "")).is_empty(),
        "the same tags in another case change nothing"
    );
    let full: Vec<String> = (0..16).map(|i| format!("t{i}")).collect();
    let crowded = [
        item(
            "C:\\a",
            &full.iter().map(String::as_str).collect::<Vec<_>>(),
            "",
        ),
        item("C:\\b", &[], ""),
    ];
    assert!(
        plan(&crowded, &[], "one-more", "").unwrap_err().contains('1'),
        "an item that would pass 16 tags is counted"
    );
}

#[test]
fn layout_keeps_the_rows_apart_at_any_scale() {
    for dpi in [96, 144, 216] {
        let l = layout(CLIENT.0 * dpi / 96, CLIENT.1 * dpi / 96, dpi);
        let bottom = |r: Rc4| r.1 + r.3;
        assert!(
            l.hint.1 >= bottom(l.tags)
                && l.color.1 >= bottom(l.hint)
                && l.note.1 >= bottom(l.color)
                && l.status.1 >= bottom(l.note)
                && l.ok.1 >= bottom(l.status),
            "{dpi}"
        );
        assert!(
            l.ok.0 + l.ok.2 <= l.cancel.0 && l.cancel.0 + l.cancel.2 <= CLIENT.0 * dpi / 96,
            "{dpi}"
        );
    }
    assert!(
        layout(CLIENT.0, 200, 96).note.3 >= 64,
        "too short a window keeps a few lines of the note (it scrolls then)"
    );
}

#[test]
fn color_choice_keeps_mixed_labels_until_explicitly_changed() {
    let items = [item("C:\\a", &["work"], "n"), item("C:\\b", &[], "")];
    let colors = [Some(ColorLabel::Red), None];
    assert_eq!(color_choice(&colors), 0);
    assert!(color_plan(&items, &colors, 0).is_empty());
    assert_eq!(color_choice(&[None, None]), 1);
    assert!(color_plan(&items, &colors, 99).is_empty());
    assert_eq!(
        color_plan(&items, &colors, 1),
        vec![
            Change::SetColor {
                path: "C:\\a".into(),
                color: None
            },
            Change::SetColor {
                path: "C:\\b".into(),
                color: None
            },
        ]
    );
    let blue = COLOR_CHOICES.iter().position(|(c, _)| *c == ColorLabel::Blue).unwrap() + 2;
    assert_eq!(color_choice(&[Some(ColorLabel::Blue)]), blue);
    assert_eq!(color_plan(&items, &colors, blue).len(), 2);
}

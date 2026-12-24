use super::*;

fn set(path: &str, tags: &[&str], note: &str) -> Change {
    Change::Set {
        path: path.into(),
        tags: tags.iter().map(|t| t.to_string()).collect(),
        note: note.into(),
    }
}

fn mv(from: &str, to: &str) -> Change {
    Change::Move {
        from: from.into(),
        to: to.into(),
    }
}

fn items(p: Parsed) -> Tags {
    match p {
        Parsed::Items(t) => t,
        Parsed::Newer(f) => panic!("newer {f}"),
        Parsed::TooLarge => panic!("too large"),
    }
}

fn round(t: &Tags) -> Tags {
    items(Tags::parse(t.format().unwrap().as_bytes()))
}

#[test]
fn tags_typed_are_trimmed_checked_and_kept_once() {
    assert_eq!(
        split_tags(" work , Home,,work, WORK "),
        Ok(vec!["work".to_string(), "Home".to_string()])
    );
    assert_eq!(split_tags(""), Ok(vec![]));
    assert_eq!(split_tags(&"x".repeat(32)), Ok(vec!["x".repeat(32)]));
    assert_eq!(split_tags(&"é".repeat(33)), Err(TagError::TooLong));
    assert_eq!(split_tags("a\tb"), Err(TagError::BadChar));
    assert_eq!(split_tags("a\nb"), Err(TagError::BadChar));
    let many: Vec<String> = (0..17).map(|i| format!("t{i}")).collect();
    assert_eq!(split_tags(&many.join(",")), Err(TagError::TooMany));
    assert_eq!(split_tags(&many[..16].join(",")).map(|v| v.len()), Ok(16));
    assert_eq!(clean_note(" a\r\nb\rc\u{7}\td "), "a\nb\nc\td");
    assert!(note_ok(&"n".repeat(2000)) && !note_ok(&"n".repeat(2001)) && !note_ok("a\u{0}b"));
}

#[test]
fn limits_hold_on_input_and_on_load() {
    let mut t = Tags::default();
    assert!(!t.apply(&set("C:\\a", &["x"; 2], ""), 1), "a repeat");
    assert!(!t.apply(&set("C:\\a", &["a,b"], ""), 1), "a comma");
    assert!(!t.apply(&set("C:\\a", &[""], ""), 1), "an empty tag");
    assert!(
        !t.apply(&set("C:\\a", &[], &"n".repeat(2001)), 1),
        "a long note"
    );
    assert!(
        !t.apply(&set("relative\\a", &["x"], ""), 1)
            && !t.apply(&set("ftp://h/a", &["x"], ""), 1)
            && !t.apply(
                &set("::{20D04FE0-3AEA-1069-A2D8-08002B30309D}", &["x"], ""),
                1
            )
    );
    assert!(t.is_empty());
    let long_tag = format!("5\t{}\t\tC:\\long-tag", "x".repeat(33));
    let long_note = format!("5\t\t{}\tC:\\long-note", "n".repeat(2001));
    let lines = [
        "format=1",
        "5\tok\t\tC:\\ok",
        "5\ta,a\t\tC:\\repeat",
        "5\ta,,b\t\tC:\\empty-tag",
        &long_tag,
        &long_note,
        "5\t\t\tC:\\nothing",
        "x\tok\t\tC:\\bad-stamp",
        "5\tok\tbad\\qescape\tC:\\bad-escape",
        "5\tok\t\tnot-a-path",
        "5\tok\t\t",
        "5\tok",
    ];
    let t = items(Tags::parse(lines.join("\r\n").as_bytes()));
    assert_eq!(t.len(), 1);
    assert_eq!(
        t.get("c:\\OK").map(|e| e.tags.clone()),
        Some(vec!["ok".to_string()])
    );
}

#[test]
fn the_file_round_trips_the_largest_entry() {
    let mut t = Tags::default();
    let tags: Vec<String> = (0..16).map(|i| format!("{i:x}{}", "\u{1F600}".repeat(31))).collect();
    let note = "\\\n\t\\n".repeat(400);
    assert_eq!(note.chars().count(), 2000);
    let path = format!("C:\\{}", "\u{4E2D}".repeat(30_000));
    assert!(t.apply(
        &Change::Set {
            path: path.clone(),
            tags: tags.clone(),
            note: note.clone()
        },
        7
    ));
    assert!(t.apply(
        &set("\\\\server\\share\\b.txt", &["two words"], "line 1\nline 2"),
        9
    ));
    let back = round(&t);
    assert_eq!(back, t);
    assert_eq!(
        back.get(&path).map(|e| (e.tags.clone(), e.note.clone(), e.stamp)),
        Some((tags, note, 7))
    );
    assert!(
        t.format()
            .unwrap()
            .starts_with("format=2\n9\ttwo words\tline 1\\nline 2\t\t\\\\server\\share\\b.txt\n"),
        "newest first"
    );
}

#[test]
fn store_budget_is_symmetric_and_never_returns_a_partial_file() {
    let mut t = Tags::default();
    assert!(t.apply(&set(r"C:\a", &["work"], "note"), 1));
    let complete = t.format().unwrap();
    assert_eq!(t.format_with_limit(complete.len()), Some(complete.clone()));
    assert_eq!(t.format_with_limit(complete.len() - 1), None);
    assert_eq!(t.format_with_limit(0), None);
    assert_eq!(
        Tags::parse(&vec![b'x'; MAX_STORE_BYTES + 1]),
        Parsed::TooLarge
    );
}

#[test]
fn a_move_cannot_silently_drop_an_overlong_descendant() {
    let mut t = Tags::default();
    let child = format!(r"C:\a\{}", "x".repeat(MAX_PATH_CHARS - 5));
    assert!(t.apply(&set(r"C:\a", &["parent"], ""), 1));
    assert!(t.apply(&set(&child, &["child"], ""), 2));
    let before = t.clone();
    assert!(!t.apply(&mv(r"C:\a", r"C:\longer"), 3));
    assert_eq!(t, before);
}

#[test]
fn keys_ignore_case_and_an_empty_set_forgets() {
    let mut t = Tags::default();
    assert!(t.apply(&set("C:\\Dir\\A.txt", &["x"], ""), 1));
    assert!(
        !t.apply(&set("C:\\Dir\\A.txt", &["x"], ""), 2),
        "the same again changes nothing"
    );
    assert_eq!(
        t.get("c:\\dir\\a.TXT").map(|e| e.path.as_str()),
        Some("C:\\Dir\\A.txt")
    );
    assert!(t.apply(&set("c:\\dir\\a.txt", &[], ""), 3));
    assert!(t.is_empty());
    assert!(!t.apply(&set("c:\\dir\\a.txt", &[], ""), 3));
}

#[test]
fn a_rename_moves_the_entry_and_everything_below_a_folder() {
    let mut t = Tags::default();
    for p in [
        "C:\\A",
        "C:\\A\\x.txt",
        "C:\\A\\Sub\\y.txt",
        "C:\\AB\\z.txt",
        "C:\\B\\stale.txt",
    ] {
        t.apply(&set(p, &["t"], ""), 1);
    }
    assert!(t.apply(&mv("C:\\a", "C:\\B"), 5));
    let mut paths: Vec<&str> = t.map.values().map(|e| e.path.as_str()).collect();
    paths.sort();
    assert_eq!(
        paths,
        [
            "C:\\AB\\z.txt",
            "C:\\B",
            "C:\\B\\Sub\\y.txt",
            "C:\\B\\stale.txt",
            "C:\\B\\x.txt"
        ],
        "C:\\AB is not below C:\\A"
    );
    assert!(t.get("C:\\B\\x.txt").is_some_and(|e| e.stamp == 5));
    assert!(
        !t.apply(&mv("C:\\A", "C:\\B"), 6),
        "the same move again changes nothing"
    );
    // A file moved onto the name of an entry that is gone replaces it.
    t.apply(&set("C:\\B\\old.txt", &["old"], ""), 1);
    t.apply(&set("C:\\new.txt", &["new"], ""), 1);
    assert!(t.apply(&mv("C:\\new.txt", "C:\\B\\old.txt"), 7));
    assert_eq!(
        t.get("C:\\B\\old.txt").map(|e| e.tags.clone()),
        Some(vec!["new".to_string()])
    );
    assert!(t.get("C:\\new.txt").is_none());
    // A change of case keeps the entry and its new spelling.
    assert!(t.apply(&mv("C:\\B\\x.txt", "C:\\B\\X.TXT"), 8));
    assert_eq!(
        t.get("c:\\b\\x.txt").map(|e| e.path.as_str()),
        Some("C:\\B\\X.TXT")
    );
    assert!(
        t.any_at_or_below("c:\\b")
            && t.any_at_or_below("C:\\B\\Sub")
            && !t.any_at_or_below("C:\\B\\S")
            && !t.any_at_or_below("C:\\none")
    );
    // Into itself: nothing; an item nobody tagged: nothing.
    assert!(!t.apply(&mv("C:\\B", "C:\\B\\inner"), 9) && !t.apply(&mv("C:\\none", "C:\\other"), 9));
    assert!(t.apply(&mv("C:\\AB", "D:\\AB"), 9) && t.get("D:\\AB\\z.txt").is_some());
}

#[test]
fn changes_replayed_over_another_windows_file_keep_both() {
    // Window B wrote x.txt's tag and a child of folder A meanwhile; window A tagged y.txt and renamed folder A.
    let mut disk = Tags::default();
    disk.apply(&set("C:\\x.txt", &["from-b"], ""), 1);
    disk.apply(&set("C:\\A\\child.txt", &["b-child"], ""), 1);
    let pending = [set("C:\\y.txt", &["from-a"], "note"), mv("C:\\A", "C:\\Renamed")];
    let mut merged = round(&disk);
    for c in &pending {
        merged.apply(c, 2);
    }
    assert_eq!(
        merged.get("C:\\x.txt").map(|e| e.tags.clone()),
        Some(vec!["from-b".to_string()])
    );
    assert_eq!(
        merged.get("C:\\y.txt").map(|e| e.note.clone()),
        Some("note".to_string())
    );
    assert!(
        merged.get("C:\\Renamed\\child.txt").is_some() && merged.get("C:\\A\\child.txt").is_none(),
        "the other window's child follows the rename"
    );
}

#[test]
fn the_oldest_change_goes_past_the_cap() {
    let mut t = Tags::default();
    for i in 0..MAX_ITEMS + 3 {
        t.map.insert(
            format!("c:\\f{i}"),
            Entry {
                path: format!("C:\\f{i}"),
                tags: vec!["t".into()],
                note: String::new(),
                color: None,
                stamp: i as u64,
            },
        );
    }
    t.apply(&set("C:\\newest", &["n"], ""), u64::MAX);
    assert_eq!(t.len(), MAX_ITEMS);
    assert!(
        t.get("C:\\f0").is_none()
            && t.get("C:\\f3").is_none()
            && t.get("C:\\f4").is_some()
            && t.get("C:\\newest").is_some()
    );
    assert_eq!(round(&t).len(), MAX_ITEMS);
}

#[test]
fn capped_parser_keeps_newest_entries_even_across_pruning_batches() {
    use std::fmt::Write;
    let mut input = String::from("format=2\n");
    for i in 0..MAX_ITEMS * 2 + 2 {
        writeln!(input, "{i}\tt\t\t\tC:\\f{i}").unwrap();
    }
    writeln!(input, "999999\tnew\t\t\tC:\\f0").unwrap();
    let t = items(Tags::parse(input.as_bytes()));
    assert_eq!(t.len(), MAX_ITEMS);
    assert_eq!(t.get(r"C:\f0").unwrap().tags, ["new"]);
    assert!(t.get(r"C:\f1").is_none());
    assert!(t.get(&format!(r"C:\f{}", MAX_ITEMS * 2 + 1)).is_some());
    assert_eq!(round(&t), t);
}

#[test]
fn a_newer_format_is_not_read() {
    assert_eq!(
        Tags::parse(b"format=3\n5\tok\t\tC:\\ok\n"),
        Parsed::Newer(3)
    );
    assert_eq!(
        Tags::parse(b"5\tok\t\tC:\\ok\nformat=99999999999999999999\n"),
        Parsed::Newer(u32::MAX)
    );
    assert!(matches!(Tags::parse(b"format=1\nformat=x\n"), Parsed::Items(t) if t.is_empty()));
}

#[test]
fn bytes_that_are_not_utf8_cost_only_their_line() {
    let mut b = b"format=1\n5\tok\t\tC:\\ok\n5\tbad\t\tC:\\".to_vec();
    b.extend([0xFF, 0xFE, b'\n']);
    b.extend(b"6\tok2\t\tC:\\ok2\n");
    assert_eq!(items(Tags::parse(&b)).len(), 2);
    // Of two lines for one item, the newer.
    let t = items(Tags::parse(b"9\tnew\t\tC:\\a\n3\told\t\tc:\\A\n"));
    assert_eq!(
        t.get("C:\\a").map(|e| e.tags.clone()),
        Some(vec!["new".to_string()])
    );
}

#[test]
fn the_debug_text_leaves_notes_out() {
    let secret = "my private words";
    let e = Entry {
        path: "C:\\a".into(),
        tags: vec![],
        note: secret.into(),
        color: None,
        stamp: 1,
    };
    let s = format!(
        "{e:?} {:?} {:?}",
        set("C:\\a", &[], secret),
        Saved(vec![("C:\\a".into(), vec![], secret.into())], Vec::new())
    );
    assert!(!s.contains(secret), "{s}");
}

#[test]
fn suggestions_and_search_view() {
    let mut t = Tags::default();
    t.apply(&set("C:\\a", &["Work", "x"], ""), 1);
    t.apply(&set("C:\\b", &["work"], "note only"), 1);
    t.apply(&set("C:\\c", &[], "note only"), 1);
    assert_eq!(t.all_tags(), ["Work", "x"]);
    let v = t.tagged();
    assert_eq!(v.0.len(), 2);
    assert_eq!(
        v.0.get("c:\\a"),
        Some(&vec!["work".to_string(), "x".to_string()])
    );
    assert_eq!(
        t.saved(&["C:\\b".into(), "C:\\none".into()]).0,
        [
            ("C:\\b".into(), vec!["work".into()], "note only".into()),
            ("C:\\none".into(), vec![], String::new())
        ]
    );
}

#[test]
fn random_bytes_never_panic() {
    // A tiny xorshift, no dependency; pieces of real lines among the junk so the checks are reached.
    const T: &[&[u8]] = &[
        b"format=",
        b"1",
        b"2",
        b"\t",
        b"\n",
        b"\r\n",
        b",",
        b"\\",
        b"\\n",
        b"\\t",
        b"\\q",
        b"C:\\",
        b"\\\\s\\h",
        b"x",
        b"99999999999999999999999",
        b"\xFF",
        b"\xC3\xA9",
        b"\x00",
        b"tag",
    ];
    let mut s = 0x9E37_79B9_7F4A_7C15u64;
    let mut next = move || {
        s ^= s << 13;
        s ^= s >> 7;
        s ^= s << 17;
        s
    };
    let mut kept = 0;
    for seed in 0..3000u64 {
        let n = next() % 200;
        let mut junk = |n: u64| -> Vec<u8> {
            (0..n)
                .flat_map(|_| T[(next() % T.len() as u64) as usize].iter().copied())
                .collect()
        };
        let mut bytes = junk(n);
        // Valid lines with one field (or none) swapped for junk.
        for l in 0..6u64 {
            let mut f: Vec<Vec<u8>> = vec![
                b"5".to_vec(),
                b"tag,t2".to_vec(),
                b"n\\nx".to_vec(),
                format!("C:\\p{}", (seed + l) % 4).into_bytes(),
            ];
            if let Some(x) = f.get_mut(((seed * 6 + l) % 5) as usize) {
                *x = junk(3);
            }
            bytes.push(b'\n');
            bytes.extend(f.join(&b'\t'));
        }
        if let Parsed::Items(t) = Tags::parse(&bytes) {
            assert!(t.len() <= MAX_ITEMS);
            for e in t.map.values() {
                assert!(
                    path_ok(&e.path)
                        && tags_ok(&e.tags)
                        && note_ok(&e.note)
                        && !(e.tags.is_empty() && e.note.is_empty() && e.color.is_none())
                );
            }
            assert_eq!(round(&t), t, "{:?}", String::from_utf8_lossy(&bytes));
            kept += t.len();
        }
    }
    assert!(kept > 50, "valid lines must come through: {kept}");
}

#[test]
fn color_migrates_and_is_independent_from_text_and_notes() {
    let path = "C:\\a";
    let mut t = items(Tags::parse(b"format=1\n5\twork\tnote\tC:\\a\n"));
    assert_eq!(t.get(path).unwrap().color, None);
    let color = Change::SetColor {
        path: path.into(),
        color: Some(ColorLabel::Blue),
    };
    let undo = t.saved_changes(std::slice::from_ref(&color));
    assert!(t.apply(&color, 6));
    assert_eq!(round(&t), t);
    assert!(t.apply(&set(path, &["other"], "edited"), 7));
    assert_eq!(t.get(path).unwrap().color, Some(ColorLabel::Blue));
    for c in undo.changes() {
        assert!(t.apply(&c, 8));
    }
    assert_eq!(t.get(path).unwrap().color, None);
    assert_eq!(t.get(path).unwrap().note, "edited");
    assert!(t.apply(&color, 9));
    assert!(t.apply(&set(path, &[], ""), 10));
    assert_eq!(t.get(path).unwrap().color, Some(ColorLabel::Blue));
    assert!(t.apply(&mv(path, "C:\\b"), 11));
    assert_eq!(
        round(&t).get("C:\\b").unwrap().color,
        Some(ColorLabel::Blue)
    );
    assert!(t.apply(
        &Change::SetColor {
            path: "C:\\b".into(),
            color: None
        },
        12
    ));
    assert!(t.is_empty());
}

#[test]
fn color_only_records_do_not_become_searchable_text_tags() {
    let mut t = Tags::default();
    assert!(t.apply(
        &Change::SetColor {
            path: "C:\\folder".into(),
            color: Some(ColorLabel::Gray)
        },
        1
    ));
    assert!(t.has_colors());
    assert!(t.tagged().0.is_empty() && t.all_tags().is_empty());
    assert_eq!(
        items(Tags::parse(b"format=2\n5\t\t\twrong-color\tC:\\bad\n")).len(),
        0
    );
}

#[test]
fn directory_color_projection_includes_only_direct_children_with_colors() {
    let mut t = Tags::default();
    for (path, color) in [
        (r"C:\Dir\a.txt", ColorLabel::Red),
        (r"C:\Dir\Folder", ColorLabel::Blue),
        (r"C:\Dir\Folder\b.txt", ColorLabel::Green),
        (r"C:\Dir2\other.txt", ColorLabel::Gray),
    ] {
        assert!(t.apply(
            &Change::SetColor {
                path: path.into(),
                color: Some(color)
            },
            1
        ));
    }
    t.apply(&set(r"C:\Dir\note.txt", &["tag"], "note"), 2);
    let colors = t.directory_colors(r"c:\dir\");
    assert_eq!(colors.len(), 2);
    assert_eq!(colors.get(r"c:\dir\a.txt"), Some(&ColorLabel::Red));
    assert_eq!(colors.get(r"c:\dir\folder"), Some(&ColorLabel::Blue));
    assert!(t.directory_colors(r"C:\nonexistent").is_empty());
}

#[test]
fn color_collection_is_global_and_only_current_color_paths() {
    let mut t = Tags::default();
    for (path, color) in [
        ("D:\\Z.txt", ColorLabel::Red),
        ("C:\\Mixed CASE", ColorLabel::Red),
        ("C:\\blue", ColorLabel::Blue),
    ] {
        assert!(t.apply(
            &Change::SetColor {
                path: path.into(),
                color: Some(color)
            },
            1
        ));
    }
    assert!(t.apply(&set("C:\\text-only", &["red"], ""), 2));
    assert_eq!(
        t.colored_paths(ColorLabel::Red),
        ["C:\\Mixed CASE", "D:\\Z.txt"]
    );
    assert_eq!(t.colored_paths(ColorLabel::Blue), ["C:\\blue"]);
    assert!(t.apply(
        &Change::SetColor {
            path: "C:\\Mixed CASE".into(),
            color: Some(ColorLabel::Green)
        },
        3
    ));
    assert_eq!(t.colored_paths(ColorLabel::Red), ["D:\\Z.txt"]);
    assert_eq!(t.colored_paths(ColorLabel::Green), ["C:\\Mixed CASE"]);
    assert!(t.colored_paths(ColorLabel::Gray).is_empty());
}

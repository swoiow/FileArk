use super::*;

fn comp(files: usize, media: usize, doc_code: usize) -> Composition {
    Composition {
        files,
        media,
        pictures: 0,
        doc_code,
    }
}

#[test]
fn composition_counts_by_extension() {
    let c = Composition::of([
        r"C:\p\a.JPG",
        r"C:\p\b.mp4",
        r"C:\p\c.rs",
        r"C:\p\README",
        r"C:\p\d.unknownext",
    ]);
    assert_eq!(
        c,
        Composition {
            pictures: 1,
            ..comp(5, 2, 1)
        }
    );
}

#[test]
fn small_or_mixed_folders_are_left_alone() {
    assert_eq!(classify(comp(11, 11, 0)), None, "below the sample floor");
    assert_eq!(
        classify(comp(20, 10, 10)),
        None,
        "50/50 is mixed, not dominant"
    );
    assert_eq!(classify(comp(20, 11, 0)), None, "55 % does not dominate");
    assert_eq!(classify(comp(0, 0, 0)), None);
}

#[test]
fn media_dominance_suggests_large_icons() {
    assert_eq!(
        classify(comp(20, 12, 0)),
        Some(Suggestion {
            view: View::Icons,
            density: Density::Balanced
        })
    );
    assert_eq!(classify(comp(12, 12, 0)).unwrap().view, View::Icons);
}

#[test]
fn doc_code_dominance_needs_a_long_list_for_compact_details() {
    assert_eq!(
        classify(comp(39, 0, 39)),
        None,
        "dominant but short: keep the roomier default"
    );
    assert_eq!(
        classify(comp(40, 0, 24)),
        Some(Suggestion {
            view: View::Details,
            density: Density::Compact
        })
    );
    assert_eq!(classify(comp(100, 0, 59)), None, "59 % does not dominate");
}

#[test]
fn streamed_add_matches_of_and_thresholds() {
    // The live-listing callers stream names through `add` one at a time;
    // the counts (and therefore the 12/40/60 % thresholds) must be exactly
    // what measuring a collected list gave.
    let names: Vec<String> = (0..40)
        .map(|i| {
            if i < 24 {
                format!(r"C:\p\f{i}.rs")
            } else {
                format!(r"C:\p\f{i}.bin")
            }
        })
        .collect();
    let mut streamed = Composition::default();
    for n in &names {
        streamed.add(n);
    }
    assert_eq!(streamed, Composition::of(names.iter().map(|n| n.as_str())));
    assert_eq!(streamed, comp(40, 0, 24));
    assert_eq!(
        classify(streamed).map(|s| s.view),
        Some(View::Details),
        "24/40 = 60 % at the compact floor, streamed or collected"
    );
}

#[test]
fn cached_family_can_be_removed_and_replaced() {
    let mut c = Composition::default();
    c.add_family(FileFamily::of_name("report.PDF"));
    c.add_family(FileFamily::of_name("photo.JPG"));
    c.remove_family(FileFamily::DocCode);
    c.add_family(FileFamily::of_name("report.bin"));
    assert_eq!(
        c,
        Composition {
            pictures: 1,
            ..comp(2, 1, 0)
        }
    );
    c.remove_family(FileFamily::Picture);
    c.remove_family(FileFamily::Other);
    assert_eq!(c, Composition::default());
}

#[test]
fn hide_names_requires_explicit_opt_in_and_known_picture_only_grid() {
    let photos = Some(Composition::of(["a.jpg", "B.PNG"]));
    let eligible = |requested, thumbs, grid, filtered, dirs, content| {
        gallery_without_idle_names(requested, thumbs, grid, filtered, dirs, content)
    };
    assert!(eligible(true, true, true, false, Some(0), photos));
    assert!(
        !eligible(false, true, true, false, Some(0), photos),
        "default visible"
    );
    assert!(!eligible(true, false, true, false, Some(0), photos));
    assert!(
        !eligible(true, true, false, false, Some(0), photos),
        "Details/List/Tiles"
    );
    assert!(
        !eligible(true, true, true, true, Some(0), photos),
        "filtered"
    );
    assert!(
        !eligible(true, true, true, false, Some(1), photos),
        "folders retain names"
    );
    assert!(
        !eligible(true, true, true, false, None, photos),
        "unknown source"
    );
    assert!(!eligible(true, true, true, false, Some(0), None));
    for mixed in [
        Composition::default(),
        Composition::of(["a.jpg", "movies.mp4"]),
        Composition::of(["a.jpg", "notes.md"]),
        Composition::of(["a.svg", "a.png"]),
    ] {
        assert!(!eligible(true, true, true, false, Some(0), Some(mixed)));
    }
    let mut c = Composition::of(["a.jpg", "B.PNG"]);
    c.remove_family(FileFamily::Picture);
    c.add_family(FileFamily::DocCode);
    assert!(
        !eligible(true, true, true, false, Some(0), Some(c)),
        "rename out of picture family"
    );
}

#[test]
fn idle_label_policy_preserves_interactive_and_unavailable_images() {
    assert!(show_gallery_name(false, true, false));
    assert!(!show_gallery_name(true, true, false));
    assert!(show_gallery_name(true, true, true));
    assert!(show_gallery_name(true, false, false));
}

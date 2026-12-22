use super::*;

fn comp(files: usize, media: usize, doc_code: usize) -> Composition {
    Composition {
        files,
        media,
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
    assert_eq!(c, comp(5, 2, 1));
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
    assert_eq!(c, comp(2, 1, 0));
    c.remove_family(FileFamily::Media);
    c.remove_family(FileFamily::Other);
    assert_eq!(c, Composition::default());
}

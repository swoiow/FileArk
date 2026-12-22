use super::*;

#[test]
fn stale_duplicate_must_not_be_deleted() {
    let p = std::env::temp_dir().join(format!("rex-dups-changed-{}", std::process::id()));
    std::fs::write(&p, b"old").unwrap();
    let stamp = p.metadata().unwrap().modified().ok();
    assert!(unchanged(&p, Some(3), stamp));
    std::fs::write(&p, b"changed").unwrap();
    assert!(!unchanged(&p, Some(3), stamp));
    std::fs::remove_file(&p).unwrap();
    assert!(!unchanged(&p, Some(3), stamp));
}

#[test]
fn duplicate_sets_are_runs_of_rows() {
    let labels = ["1 KB".to_string(), "2 KB".to_string()];
    let runs = set_runs([0, 0, 0, 1, 1].into_iter(), &labels);
    assert_eq!(runs, [("1 KB".to_string(), 0), ("2 KB".to_string(), 3)]);
    assert_eq!(
        freeable(&runs, &[Some(10), Some(10), Some(10), Some(5), Some(5)]),
        (2, 5, 25)
    );
    // After a delete took a set down to one row: the run stays, it no longer counts.
    let runs = set_runs([0, 1, 1].into_iter(), &labels);
    assert_eq!(runs.len(), 2);
    assert_eq!(
        freeable(&runs, &[Some(1024), Some(2048), Some(2048)]),
        (1, 2, 2048)
    );
    assert!(set_runs(std::iter::empty(), &labels).is_empty());
}

#[test]
fn sets_end_in_order_of_wasted_space_then_path() {
    let rows = [
        (0, 10, r"C:\b"),
        (0, 10, r"C:\c"),
        (1, 100, r"C:\x"),
        (1, 100, r"C:\y"),
        (2, 10, r"C:\a"),
        (2, 10, r"C:\d"),
        (3, 5, r"C:\e"),
        (3, 5, r"C:\f"),
        (3, 5, r"C:\g"),
    ];
    let rank = ranks(4, rows.iter().map(|(s, b, p)| (*s, *b, Path::new(*p))));
    // Wasted: set 1 100; sets 0, 2 and 3 10 each, in the order of their first paths C:\a, C:\b, C:\e.
    assert_eq!(rank, [2, 0, 1, 3]);
}

#[test]
fn the_first_path_of_each_set_is_kept() {
    let rows = [
        (0, r"C:\b\x.txt"),
        (0, r"C:\a\x.txt"),
        (0, r"C:\c\x.txt"),
        (1, r"C:\z"),
        (1, r"C:\y"),
    ];
    let keep = keepers(rows.iter().map(|(s, p)| (*s, Path::new(*p))));
    assert_eq!(keep[&0].0, 1);
    assert_eq!(keep[&1].0, 4);
}

use std::sync::atomic::{AtomicBool, Ordering};

use super::*;

fn area() -> Rect {
    Rect {
        l: 0.0,
        t: 0.0,
        r: 600.0,
        b: 400.0,
    }
}

fn overlaps(a: &Rect, b: &Rect) -> bool {
    a.l < b.r - 1e-9 && b.l < a.r - 1e-9 && a.t < b.b - 1e-9 && b.t < a.b - 1e-9
}

fn inside(r: &Rect, outer: &Rect) -> bool {
    r.l >= outer.l - 1e-9 && r.t >= outer.t - 1e-9 && r.r <= outer.r + 1e-9 && r.b <= outer.b + 1e-9
}

fn check(sizes: &[u64], a: Rect) -> Vec<Rect> {
    let rs = squarify(sizes, a);
    assert_eq!(rs.len(), sizes.len());
    let total: u64 = sizes.iter().sum();
    let sum: f64 = rs.iter().map(Rect::area).sum();
    if total > 0 {
        assert!(
            (sum - a.area()).abs() < 1e-6 * a.area(),
            "total area kept: {sum} of {}",
            a.area()
        );
    }
    for (i, r) in rs.iter().enumerate() {
        assert!(inside(r, &a), "{r:?} inside {a:?}");
        let want = if total == 0 {
            0.0
        } else {
            sizes[i] as f64 / total as f64 * a.area()
        };
        assert!(
            (r.area() - want).abs() < 1e-6 * a.area(),
            "item {i}: {} for {want}",
            r.area()
        );
        for s in &rs[i + 1..] {
            assert!(!overlaps(r, s), "{r:?} overlaps {s:?}");
        }
    }
    rs
}

#[test]
fn areas_follow_sizes_and_tile_the_area() {
    check(&[6, 6, 4, 3, 2, 2, 1], area());
    check(
        &[500, 400, 300, 120, 80, 33, 10, 9, 8, 1],
        Rect {
            l: 10.0,
            t: 20.0,
            r: 211.0,
            b: 87.5,
        },
    );
    let many: Vec<u64> = (1..=300).rev().map(|i| i * i).collect();
    check(&many, area());
}

#[test]
fn the_classic_example_is_square_enough() {
    // Bruls et al.'s example: no rectangle worse than 3:1 on a 6x4 area.
    for r in check(
        &[6, 6, 4, 3, 2, 2, 1],
        Rect {
            l: 0.0,
            t: 0.0,
            r: 6.0,
            b: 4.0,
        },
    ) {
        assert!(r.w().max(r.h()) / r.w().min(r.h()) <= 3.0 + 1e-9, "{r:?}");
    }
}

#[test]
fn equal_sizes_lay_out_the_same_every_time() {
    let a = check(&[5; 9], area());
    assert_eq!(a, squarify(&[5; 9], area()));
    for r in &a {
        assert!((r.area() - a[0].area()).abs() < 1e-6);
    }
}

#[test]
fn zero_sizes_get_empty_rectangles() {
    let rs = check(&[10, 0, 5, 0], area());
    assert_eq!(rs[1].area(), 0.0);
    assert_eq!(rs[3].area(), 0.0);
    assert!(check(&[0, 0], area()).iter().all(|r| r.area() == 0.0));
    assert!(check(&[], area()).is_empty());
}

#[test]
fn one_giant_item_takes_nearly_all() {
    let rs = check(&[1_000_000_000_000, 1, 1, 1], area());
    assert!(rs[0].area() > 0.999 * area().area());
    assert_eq!(check(&[42], area())[0], area());
}

#[test]
fn neighbours_share_edges_exactly() {
    // Rounded at the edges, the rectangles still tile the pixels: the rounded areas add up to the whole.
    let rs = squarify(
        &[97, 64, 31, 30, 12, 9, 7, 5, 3, 2, 1],
        Rect {
            l: 0.0,
            t: 0.0,
            r: 333.0,
            b: 177.0,
        },
    );
    let px: f64 = rs
        .iter()
        .map(|r| (r.r.round() - r.l.round()) * (r.b.round() - r.t.round()))
        .sum();
    assert_eq!(px, 333.0 * 177.0);
}

fn sample() -> Tree {
    let mut t = Tree::new("root");
    let a = t.add(0, "a", 0, true);
    t.add(a, "a1.bin", 600, false);
    let a2 = t.add(a, "a2", 0, true);
    t.add(a2, "deep.txt", 100, false);
    t.add(0, "b.iso", 300, false);
    t.add(0, "empty.txt", 0, false);
    t
}

#[test]
fn sizes_and_counts_add_up_the_tree() {
    let t = sample();
    assert_eq!(t.node(0).size, 1000);
    assert_eq!(t.node(0).items, 6);
    let a = t.child_named(0, "A").expect("a");
    assert_eq!((t.node(a).size, t.node(a).items), (700, 3));
    assert_eq!(
        t.by_size(0).iter().map(|&i| t.name(i)).collect::<Vec<_>>(),
        ["a", "b.iso", "empty.txt"]
    );
    let deep = t.child_named(t.child_named(a, "a2").expect("a2"), "deep.txt").expect("deep");
    assert_eq!(
        t.path(Path::new(r"C:\x"), deep),
        PathBuf::from(r"C:\x\a\a2\deep.txt")
    );
    assert_eq!(t.chain(deep).len(), 4);
}

#[test]
fn removing_takes_the_subtree_out_of_every_total() {
    let mut t = sample();
    let a = t.child_named(0, "a").expect("a");
    let a2 = t.child_named(a, "a2").expect("a2");
    t.remove(a2);
    assert_eq!((t.node(a).size, t.node(a).items), (600, 1));
    assert_eq!((t.node(0).size, t.node(0).items), (900, 4));
    assert!(t.child_named(a, "a2").is_none());
    assert!(t.chain(a2).is_empty(), "a removed node has no path");
    t.remove(0); // the root stays
    assert_eq!(t.node(0).size, 900);
}

#[test]
fn the_layout_nests_folders_and_folds_small_items() {
    let mut t = Tree::new("root");
    let big = t.add(0, "big", 0, true);
    for i in 0..4 {
        t.add(big, &format!("f{i}"), 1000, false);
    }
    t.add(0, "mid", 2000, false);
    for i in 0..50 {
        t.add(0, &format!("tiny{i}"), 1, false);
    }
    let nest = Nest {
        depth: 1,
        min_inside: 40.0,
        min_area: 100.0,
        header: 20.0,
        pad: 2.0,
        max_items: 1000,
    };
    let cells = layout(&t, 0, area(), &nest);
    let top: Vec<&Cell> = cells.iter().filter(|c| c.depth == 0).collect();
    assert_eq!(top.len(), 3, "big, mid and the rest of the tiny files");
    let rest = top.iter().find(|c| c.node == NONE).expect("rest");
    assert_eq!(rest.rest, (50, 50));
    let sum: f64 = top.iter().map(|c| c.rect.area()).sum();
    assert!((sum - area().area()).abs() < 1e-6);
    let big_cell = top.iter().find(|c| c.node == big).expect("big");
    let inner: Vec<&Cell> = cells.iter().filter(|c| c.depth == 1).collect();
    assert_eq!(inner.len(), 4);
    assert!(inner.iter().all(|c| c.parent == big && inside(&c.rect, &big_cell.rect)));
    let at = |n: u32| cells.iter().position(|c| c.node == n);
    assert!(
        at(big) < inner.first().and_then(|c| at(c.node)),
        "parents come first"
    );
}

fn reach_all(rects: &[Rect], from: usize) -> bool {
    let mut seen = vec![false; rects.len()];
    let mut todo = vec![from];
    while let Some(i) = todo.pop() {
        if std::mem::replace(&mut seen[i], true) {
            continue;
        }
        todo.extend(
            [Dir::Left, Dir::Right, Dir::Up, Dir::Down]
                .iter()
                .filter_map(|&d| neighbour(rects, i, d)),
        );
    }
    seen.iter().all(|&s| s)
}

#[test]
fn arrows_move_to_the_rectangle_beside() {
    // a | b        (b spans to x=120)
    // c | d | e
    let r = |l, t, rr, b| Rect { l, t, r: rr, b };
    let rects = [
        r(0.0, 0.0, 50.0, 50.0),
        r(50.0, 0.0, 120.0, 50.0),
        r(0.0, 50.0, 50.0, 100.0),
        r(50.0, 50.0, 100.0, 100.0),
        r(100.0, 50.0, 120.0, 100.0),
    ];
    assert_eq!(neighbour(&rects, 0, Dir::Right), Some(1));
    assert_eq!(neighbour(&rects, 0, Dir::Down), Some(2));
    assert_eq!(neighbour(&rects, 0, Dir::Left), None);
    assert_eq!(neighbour(&rects, 0, Dir::Up), None);
    assert_eq!(neighbour(&rects, 3, Dir::Right), Some(4));
    assert_eq!(neighbour(&rects, 4, Dir::Up), Some(1));
    assert_eq!(
        neighbour(&rects, 1, Dir::Down),
        Some(3),
        "the one more in line"
    );
    assert_eq!(neighbour(&rects, 2, Dir::Right), Some(3));
    assert!((0..rects.len()).all(|i| reach_all(&rects, i)));
}

#[test]
fn arrows_reach_every_rectangle_of_a_real_map() {
    let mut sizes: Vec<u64> = (1..=40).map(|i| i * 37 % 101 + 1).collect();
    sizes.sort_by(|a, b| b.cmp(a));
    let rects = squarify(&sizes, area());
    assert!(reach_all(&rects, 0));
}

#[test]
fn the_walk_counts_files_skips_links_and_numbers_like_the_tree() {
    let dir = std::env::temp_dir().join(format!("rexplorer-usage-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("sub").join("deeper")).expect("dirs");
    std::fs::write(dir.join("a.bin"), vec![0u8; 3000]).expect("a");
    std::fs::write(dir.join("sub").join("b.bin"), vec![0u8; 500]).expect("b");
    std::fs::write(dir.join("sub").join("deeper").join("c.bin"), vec![0u8; 25]).expect("c");
    // A junction back to the folder itself: followed, it would count everything again, and again.
    let made = std::process::Command::new("cmd")
        .args(["/c", "mklink", "/J"])
        .arg(dir.join("loop"))
        .arg(&dir)
        .output()
        .is_ok_and(|o| o.status.success());
    let mut tree = Tree::new("root");
    let cancel = AtomicBool::new(false);
    let skipped = scan(&dir, &|| cancel.load(Ordering::Relaxed), &mut |batch, _| {
        for f in batch {
            tree.add(f.parent, &f.name, f.size, f.dir);
        }
        true
    });
    assert_eq!(skipped, Some(ScanOutcome::default()));
    assert_eq!(tree.node(0).size, 3525);
    assert_eq!(tree.node(0).items, 5, "a.bin, sub, b.bin, deeper, c.bin");
    assert!(made, "mklink /J made the junction");
    assert!(
        tree.child_named(0, "loop").is_none(),
        "the junction is not walked"
    );
    let sub = tree.child_named(0, "sub").expect("sub");
    assert_eq!(tree.node(sub).size, 525);
    assert_eq!(
        tree.node(tree.child_named(sub, "deeper").expect("deeper")).size,
        25
    );
    cancel.store(true, Ordering::Relaxed);
    assert_eq!(
        scan(&dir, &|| cancel.load(Ordering::Relaxed), &mut |_, _| true),
        None,
        "a cancelled walk stops"
    );
    let _ = std::process::Command::new("cmd")
        .args(["/c", "rmdir"])
        .arg(dir.join("loop"))
        .output();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn an_unreadable_folder_is_counted_as_skipped() {
    let cancel = AtomicBool::new(false);
    let missing =
        std::env::temp_dir().join(format!("rexplorer-usage-missing-{}", std::process::id()));
    assert_eq!(
        scan(&missing, &|| cancel.load(Ordering::Relaxed), &mut |_, _| {
            true
        }),
        Some(ScanOutcome {
            skipped: 1,
            limited: false
        })
    );
}

#[test]
fn a_node_is_compact() {
    assert_eq!(std::mem::size_of::<Node>(), 32);
}

#[test]
fn long_paths_get_the_long_prefix() {
    assert_eq!(long(Path::new(r"C:\a")), PathBuf::from(r"\\?\C:\a"));
    assert_eq!(
        long(Path::new(r"\\srv\share\x")),
        PathBuf::from(r"\\?\UNC\srv\share\x")
    );
    assert_eq!(long(Path::new(r"\\?\C:\a")), PathBuf::from(r"\\?\C:\a"));
}

#[test]
fn budget_admission_is_atomic_and_releases_frontier() {
    let dir = Path::new(r"C:\usage\child");
    let node = tree_metadata_cost("child");
    let mut b = ScanBudget {
        tree: 0,
        frontier: 0,
        tree_limit: node * 2,
        frontier_limit: path_bytes(dir),
    };
    assert!(b.admit("child", Some(dir)));
    assert!(!b.admit("child", Some(dir)), "frontier would exceed budget");
    assert_eq!(
        b.tree, node,
        "a rejected entry did not consume tree capacity"
    );
    b.visited(dir);
    assert!(b.admit("child", Some(dir)));
    b.visited(dir);
    assert!(!b.admit("child", None), "tree metadata is retained");
}

#[test]
fn the_walk_has_a_hard_batch_boundary_inside_one_directory() {
    let dir = std::env::temp_dir().join(format!("rexplorer-usage-batch-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    for i in 0..BATCH_NODES + 1 {
        std::fs::write(dir.join(format!("{i:05}")), []).unwrap();
    }
    let cancel = AtomicBool::new(false);
    let mut count = 0;
    let mut batches = 0;
    let result = scan(&dir, &|| cancel.load(Ordering::Relaxed), &mut |batch, _| {
        assert!(batch.len() <= BATCH_NODES);
        count += batch.len();
        batches += 1;
        true
    });
    assert_eq!(result, Some(ScanOutcome::default()));
    assert_eq!(count, BATCH_NODES + 1);
    assert!(batches >= 2);
    // Stop with the first admitted slice, before consuming the rest.
    let mut calls = 0;
    assert_eq!(
        scan(&dir, &|| cancel.load(Ordering::Relaxed), &mut |_, _| {
            calls += 1;
            false
        }),
        None
    );
    assert_eq!(calls, 1);
    let mut tree = Tree::new("root");
    let result = scan_bounded(
        &dir,
        &|| cancel.load(Ordering::Relaxed),
        &mut |batch, _| {
            for f in batch {
                tree.add(f.parent, &f.name, f.size, f.dir);
            }
            true
        },
        tree_metadata_cost("") + tree_metadata_cost("00000"),
        FRONTIER_BYTES,
    );
    std::fs::remove_dir_all(&dir).unwrap();
    assert_eq!(
        result,
        Some(ScanOutcome {
            skipped: 0,
            limited: true
        })
    );
    assert_eq!(tree.len(), 2, "root and exactly one admitted child");
}

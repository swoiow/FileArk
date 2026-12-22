use super::*;

#[test]
fn score_prefers_word_starts() {
    assert!(score("Documents", "doc") > score("dot config", "doc"));
    assert_eq!(score("xyz", "a"), None);
    let wr = score("WORK-RELATED", "wr");
    assert!(wr.is_some() && wr > score("awareness", "wr"));
}

#[test]
fn rank_sorts_and_limits() {
    let c = |t: &str| Candidate {
        text: t.into(),
        target: t.into(),
    };
    let cands = [c("a_dot_config"), c("Documents"), c("docs")];
    let r = rank(&cands, "doc", 2);
    assert_eq!(r.len(), 2);
    assert_eq!(r[0].0.text, "docs");
    assert_eq!(r[1].0.text, "Documents");
}

#[test]
fn a_second_list_keeps_its_own_file_and_cap() {
    let dir = std::env::temp_dir().join(format!("rexplorer-fuzzy-two-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let (folders, searches) = (dir.join("recent.txt"), dir.join("searches.txt"));
    let (mut f, mut s) = (
        Recent::load(folders.clone()),
        Recent::load_capped(searches.clone(), 20),
    );
    f.push("C:\\a");
    for i in 0..25 {
        s.push(&format!("q{i}"));
    }
    s.push("Q24");
    assert_eq!(
        (
            s.items().len(),
            s.items()[0].as_str(),
            s.items()[1].as_str()
        ),
        (20, "Q24", "q23"),
        "newest first, no repeat ignoring case"
    );
    f.save();
    s.save();
    s.clear();
    assert_eq!(
        Recent::load_capped(searches.clone(), 20).items().len(),
        20,
        "cleared in memory until saved"
    );
    s.save();
    assert!(Recent::load_capped(searches.clone(), 20).items().is_empty());
    // Two windows: the second read the file before the first cleared it; reloading before its push keeps the Clear.
    let (mut one, mut two) = (
        Recent::load_capped(searches.clone(), 20),
        Recent::load_capped(searches.clone(), 20),
    );
    one.push("old");
    one.save();
    two.reload();
    one.clear();
    one.save();
    two.reload();
    two.push("new");
    two.save();
    assert_eq!(Recent::load_capped(searches, 20).items(), ["new"]);
    assert_eq!(
        Recent::load(folders).items(),
        ["C:\\a"],
        "the other list is untouched"
    );
    std::fs::write(
        dir.join("long.txt"),
        (0..30).map(|i| format!("l{i}\n")).collect::<String>(),
    )
    .unwrap();
    assert_eq!(
        Recent::load_capped(dir.join("long.txt"), 20).items().len(),
        20,
        "a longer file is cut on load"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn recent_round_trips() {
    let dir = std::env::temp_dir().join(format!("rexplorer-fuzzy-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let f = dir.join("recent.txt");
    let mut r = Recent::load(f.clone());
    assert!(r.items().is_empty());
    r.push("a");
    r.push("b");
    r.push("A");
    assert_eq!(r.items(), ["A", "b"]);
    r.save();
    let mut r = Recent::load(f);
    assert_eq!(r.items(), ["A", "b"]);
    r.remove("B");
    assert_eq!(r.items(), ["A"]);
    for i in 0..250 {
        r.push(&format!("p{i}"));
    }
    assert_eq!(r.items().len(), 200);
    // A name with a line break would be two places in the file.
    r.push("ftp://h/a\nC:\\Windows");
    r.push("x\ry");
    assert_eq!(r.items().len(), 200);
    assert!(r.items().iter().all(|i| !i.contains(['\n', '\r'])));
    let _ = std::fs::remove_dir_all(&dir);
}

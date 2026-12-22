use super::*;

#[test]
fn the_message_says_all_verified_or_names_each_problem() {
    let all = Summary {
        verified: 3,
        ..Default::default()
    };
    assert_eq!(message(&all), (trn("dlg.verify.verified", 3), true));
    let many: Vec<String> = (0..MAX_NAMED + 2).map(|i| format!("c:\\d\\{i}.txt")).collect();
    let bad = Summary {
        verified: 1,
        differ: many,
        unreadable: vec![("c:\\d\\x".into(), "denied".into())],
        unverified: vec!["c:\\s\\y".into()],
    };
    let (text, ok) = message(&bad);
    assert!(!ok);
    assert!(
        text.contains("  c:\\d\\0.txt") && !text.contains(&format!("{}.txt", MAX_NAMED)),
        "{text}"
    );
    assert!(
        text.contains(&trf("dlg.verify.more", &[("count", &2)]))
            && text.contains("c:\\d\\x: denied")
            && text.contains("  c:\\s\\y"),
        "{text}"
    );
}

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

#[test]
fn verification_admission_bounds_retained_snapshot_bytes_and_rows() {
    let one = (
        "C:\\a".to_string(),
        Some("C:\\b".to_string()),
        windows::Win32::Foundation::S_OK,
    );
    let small = vec![one.clone(); 5];
    assert!(report_fits(&small, small.capacity()));
    let too_many = vec![(String::new(), None, windows::Win32::Foundation::S_OK); MAX_REPORTS + 1];
    assert!(!report_fits(&too_many, too_many.capacity()));
    // Even if the logical content is short, retained String capacity counts.
    let mut large_name = String::with_capacity(MAX_REPORT_BYTES);
    large_name.push('a');
    let large = vec![(large_name, None, windows::Win32::Foundation::S_OK)];
    assert!(!report_fits(&large, large.capacity()));
}

#[test]
fn named_result_details_are_formatted_only_up_to_the_visible_limit() {
    let formatted = std::cell::Cell::new(0);
    let _ = named_lines(
        1000,
        (0..1000).map(|n| {
            formatted.set(formatted.get() + 1);
            n.to_string()
        }),
    );
    assert_eq!(formatted.get(), MAX_NAMED);
}

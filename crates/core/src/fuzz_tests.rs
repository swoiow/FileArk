use super::*;

/// Hostile shapes the seeded junk rarely builds: huge lines, NUL, a lone surrogate (lossy-decoded, as every
/// file read does), deep nesting and numbers past every integer width.
fn hostile() -> Vec<String> {
    let surrogate = String::from_utf16_lossy(&[0xD800, b'a' as u16, 0xDC00, 0xD83D]);
    let big = "99999999999999999999999999999999";
    let mut v = vec![
        "a".repeat(1 << 20),
        "[".repeat(100_000),
        "=".repeat(100_000),
        format!("k={}", "v".repeat(1 << 20)),
        format!("[{}]\nk=v", "s".repeat(1 << 16)),
        "\n".repeat(100_000),
        "\0".into(),
        format!("[\0]\n\0=\0\n{surrogate}={surrogate}"),
        surrogate.clone(),
        "{".repeat(100_000) + "\"tag_name\":\"v1.2.3\"",
        format!("{{\"tag_name\": \"{big}.{big}.{big}\"}}"),
        format!("{{\"tag_name\": \"{}\"}}", "9.".repeat(100_000)),
        "\"tag_name\":\"".into(),
        format!(
            "size:>{big}kb size:{big}..{big} size:18446744073709551615gb size:-{big} size:1e999 size:{}",
            "9".repeat(5000)
        ),
        format!(
            "date:{big}-1-1 date:>{big} date:{big} days ago date:last {big} date:9223372036854775807 date:-{big}"
        ),
        format!(
            "ext:{} kind:\0 \"{}",
            ";".repeat(100_000),
            "x".repeat(1 << 16)
        ),
        "\"".repeat(100_001),
        format!("#{big} #FFFFF\0 {surrogate}"),
        format!("0:{big}"),
    ];
    v.push(v[0].replace('a', "\u{202e}\u{1F600}"));
    v
}

#[test]
fn hostile_inputs_through_every_text_parser() {
    for t in hostile() {
        ini_file(&t);
        language_file(&t);
        archive_member(&t);
        search_query(&t);
        update_response(t.as_bytes());
        drop_files(t.as_bytes());
        let parts: Vec<String> = t.split('\n').take(6).map(String::from).collect();
        command_line(&t, &parts, &parts, true);
    }
}

#[test]
fn same_seed_same_stream_and_bounded() {
    let (mut a, mut b) = (Rng::new(3), Rng::new(3));
    assert!((0..50).all(|_| a.step() == b.step()));
    assert_ne!(Rng::new(1).step(), Rng::new(2).step());
    let mut r = Rng::new(0);
    assert!((0..1000).all(|_| r.below(7) < 7));
    assert_eq!(r.below(0), 0);
    assert!(r.text(TOKENS, 5).len() < 5 * 32);
}

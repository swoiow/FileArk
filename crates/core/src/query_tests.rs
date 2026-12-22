use super::*;

/// Wednesday 2026-11-11.
fn today() -> i64 {
    days_from_civil(2026, 11, 11)
}

fn p(text: &str) -> Query {
    Query::parse_at(text, today(), 0)
}

fn day(y: i64, m: i64, d: i64) -> i64 {
    days_from_civil(y, m, d)
}

fn tests(q: &Query) -> Vec<Test> {
    q.groups.iter().flatten().map(|t| t.test.clone()).collect()
}

/// The plain words, in the order they were typed.
fn words(q: &Query) -> Vec<String> {
    tests(q)
        .into_iter()
        .filter_map(|t| if let Test::Word(w) = t { Some(w) } else { None })
        .collect()
}

fn date(q: &str) -> Option<(i64, i64)> {
    tests(&p(q)).into_iter().find_map(|t| {
        if let Test::Date(a, b) = t {
            Some((a, b))
        } else {
            None
        }
    })
}

fn date_at(q: &str, today: i64, week_start: i64) -> Option<(i64, i64)> {
    tests(&Query::parse_at(q, today, week_start)).into_iter().find_map(|t| {
        if let Test::Date(a, b) = t {
            Some((a, b))
        } else {
            None
        }
    })
}

fn size(q: &str) -> Option<(u64, u64)> {
    tests(&p(q)).into_iter().find_map(|t| {
        if let Test::Size(a, b) = t {
            Some((a, b))
        } else {
            None
        }
    })
}

/// The name alone (no facts at all).
fn nm(q: &Query, name: &str) -> bool {
    q.matches(
        name,
        name,
        || panic!("folder asked"),
        || panic!("size asked"),
        || panic!("date asked"),
        || panic!("contents asked"),
    )
}

/// The filters on an item named `name`, its facts as given.
fn mm(q: &str, name: &str, folder: bool) -> bool {
    p(q).matches(name, name, || folder, || None, || None, || None)
}

fn term(not: bool, test: Test) -> Term {
    Term { not, test }
}

fn w(text: &str) -> Test {
    Test::Word(text.into())
}

#[test]
fn tag_terms_look_in_the_tags_given() {
    let mut t = crate::tags::Tags::default();
    let set = |path: &str, tags: &[&str]| crate::tags::Change::Set {
        path: path.into(),
        tags: tags.iter().map(|t| t.to_string()).collect(),
        note: String::new(),
    };
    t.apply(&set("C:\\d\\a.txt", &["Work", "two words"]), 1);
    t.apply(&set("C:\\d\\b.txt", &["home"]), 1);
    let tagged = t.tagged();
    let on = |q: &str, path: &str| {
        let name = path.rsplit('\\').next().unwrap_or_default().to_string();
        p(q).with_tags(tagged.clone()).matches_lazy(
            &name,
            || name.clone(),
            || path.to_string(),
            || false,
            || None,
            || None,
            || None,
        )
    };
    assert_eq!(tests(&p("tag:Work")), [Test::Tag("work".into())]);
    assert_eq!(
        tests(&p("tag:")),
        [Test::Tag(String::new())],
        "tag: alone is any tag, not a plain word"
    );
    assert_eq!(
        tests(&p(r#"tag:"two words""#)),
        [Test::Tag("two words".into())]
    );
    assert_eq!(tests(&p("etiqueta:casa")), [Test::Tag("casa".into())]);
    assert!(
        on("tag:work", "C:\\d\\A.TXT")
            && !on("tag:work", "C:\\d\\b.txt")
            && !on("tag:work", "C:\\d\\c.txt")
    );
    assert!(
        on(r#"tag:"two words""#, "C:\\d\\a.txt")
            && on("tag:wo*", "C:\\d\\a.txt")
            && !on("tag:wor", "C:\\d\\a.txt"),
        "a whole tag, or a wildcard"
    );
    assert!(on("tag:", "C:\\d\\b.txt") && !on("tag:", "C:\\d\\c.txt"));
    // With the other terms: a name, an OR, a NOT.
    assert!(on("a tag:work", "C:\\d\\a.txt") && !on("b tag:work", "C:\\d\\b.txt"));
    assert!(
        on("tag:work OR tag:home", "C:\\d\\b.txt")
            && on("-tag:work", "C:\\d\\b.txt")
            && !on("-tag:work", "C:\\d\\a.txt")
    );
    // Without tags handed over, nothing carries one; the name alone does not decide it.
    assert!(!p("tag:work").matches("a.txt", "a.txt", || false, || None, || None, || None));
    assert_eq!(p("tag:work").name_verdict("a.txt"), None);
    assert!(!p("tag:work").needs_meta());
    // path_matches (the indexes' rows) asks the path too.
    assert!(p("tag:home").with_tags(tagged.clone()).path_matches(Path::new("C:\\d\\b.txt")));
    assert!(
        format!("{:?}", p("tag:x").with_tags(tagged)).contains("Tagged(2 items)"),
        "no tag list or note in a debug line"
    );
}

#[test]
fn civil_round_trip() {
    for z in [-800_000, -1, 0, 1, 19_000, day(2024, 2, 29), day(2026, 11, 11), 2_000_000] {
        let (y, m, d) = civil_from_days(z);
        assert_eq!(days_from_civil(y, m, d), z, "{z}");
    }
    assert_eq!(day(1970, 1, 1), 0);
    assert_eq!((today() + 3).rem_euclid(7), 2, "2026-11-11 is a Wednesday");
}

#[test]
fn plain_words_and_quotes() {
    let q = p(r#"Report  "two words" C:x"#);
    assert_eq!(words(&q), ["report", "two words", "c:x"]);
    assert!(!q.needs_meta());
    assert!(nm(&q, "My Report with two words in C:x"));
    assert!(!nm(&q, "report"));
    assert!(p("").is_empty() && p("   ").is_empty());
    assert!(!p("kind:folder").is_empty());
    assert!(mm("kind:folder", "anything", true), "no words: every name");
}

#[test]
fn kinds_including_spanish() {
    let m = mm;
    assert!(m("kind:folder", "Docs", true) && !m("kind:folder", "a.txt", false));
    assert!(m("tipo:carpeta", "Docs", true));
    assert!(
        m("kind:picture", "a.JPG", false)
            && m("kind:pic", "a.heic", false)
            && m("tipo:imagen", "a.png", false)
    );
    assert!(!m("kind:picture", "a.txt", false) && !m("kind:picture", "pics.jpg", true));
    assert!(m("kind:document", "a.docx", false) && m("tipo:documento", "a.pdf", false));
    assert!(m("kind:music", "a.flac", false) && m("tipo:música", "a.mp3", false));
    assert!(
        m("kind:video", "a.mkv", false)
            && m("tipo:vídeo", "a.mp4", false)
            && !m("kind:video", "a.mp3", false)
    );
    assert_eq!(
        words(&p("kind:banana")),
        ["kind:banana"],
        "an unknown kind is a plain word"
    );
}

#[test]
fn dates_relative_and_absolute() {
    let d = date;
    assert_eq!(d("date:today"), Some((today(), today() + 1)));
    assert_eq!(d("fecha:ayer"), Some((today() - 1, today())));
    // Week from Monday 2026-11-09.
    assert_eq!(
        d("date:this week"),
        Some((day(2026, 11, 9), day(2026, 11, 16)))
    );
    assert_eq!(
        d("date:last week"),
        Some((day(2026, 11, 2), day(2026, 11, 9)))
    );
    assert_eq!(
        d("fecha:la semana pasada"),
        Some((day(2026, 11, 2), day(2026, 11, 9)))
    );
    assert_eq!(
        date_at("date:this week", today(), 6),
        Some((day(2026, 11, 8), day(2026, 11, 15))),
        "weeks from Sunday"
    );
    assert_eq!(
        d("date:this month"),
        Some((day(2026, 11, 1), day(2026, 12, 1)))
    );
    assert_eq!(
        d("date:last month"),
        Some((day(2026, 10, 1), day(2026, 11, 1)))
    );
    assert_eq!(
        date_at("date:last month", day(2026, 1, 15), 0),
        Some((day(2025, 12, 1), day(2026, 1, 1))),
        "across a year"
    );
    assert_eq!(
        d("date:this year"),
        Some((day(2026, 1, 1), day(2027, 1, 1)))
    );
    assert_eq!(
        d("fecha:el año pasado"),
        Some((day(2025, 1, 1), day(2026, 1, 1)))
    );
    assert_eq!(d("date:2024"), Some((day(2024, 1, 1), day(2025, 1, 1))));
    assert_eq!(d("date:2024-02"), Some((day(2024, 2, 1), day(2024, 3, 1))));
    assert_eq!(d("date:>2024-01-01"), Some((day(2024, 1, 2), i64::MAX)));
    assert_eq!(d("date:>=2024-01-01"), Some((day(2024, 1, 1), i64::MAX)));
    assert_eq!(d("date:<2024"), Some((i64::MIN, day(2024, 1, 1))));
    assert_eq!(d("date:<=2024-01-01"), Some((i64::MIN, day(2024, 1, 2))));
    assert_eq!(
        d("date:2023..2024-06"),
        Some((day(2023, 1, 1), day(2024, 7, 1)))
    );
    let q = p("report date:last week notes");
    assert_eq!(
        words(&q),
        ["report", "notes"],
        "the phrase takes only its own words"
    );
    assert_eq!(words(&p("date:last")), ["date:last"]);
    assert_eq!(words(&p("date:2024-13-01")), ["date:2024-13-01"]);
    let m =
        |q: &str, d: i64| p(q).matches("a.txt", "a.txt", || false, || None, || Some(d), || None);
    assert!(m("date:today", today()) && !m("date:today", today() - 1));
    assert!(!mm("date:today", "a.txt", false), "no date: no match");
}

#[test]
fn sizes_named_and_compared() {
    const K: u64 = 1024;
    let s = size;
    assert_eq!(s("size:empty"), Some((0, 1)));
    assert_eq!(s("tamaño:diminuto"), Some((1, 16 * K + 1)));
    assert_eq!(s("size:gigantic"), Some((4 * K * K * K + 1, u64::MAX)));
    assert_eq!(s("size:>10MB"), Some((10 * K * K + 1, u64::MAX)));
    assert_eq!(s("size:>medium"), Some((128 * K * K + 1, u64::MAX)));
    assert_eq!(s("size:>=10mb"), Some((10 * K * K, u64::MAX)));
    assert_eq!(s("size:<1kb"), Some((0, K)));
    assert_eq!(
        s("size:1.5GB"),
        Some((3 * K * K * K / 2, 5 * K * K * K / 2))
    );
    assert_eq!(s("size:100..200"), Some((100, 201)));
    assert_eq!(words(&p("size:banana")), ["size:banana"]);
    let m = |q: &str, n: u64, folder: bool| {
        p(q).matches("a.bin", "a.bin", || folder, || Some(n), || None, || None)
    };
    assert!(
        m("size:empty", 0, false) && !m("size:empty", 1, false) && !m("size:empty", 0, true),
        "folders have no size"
    );
    assert!(m("size:medium", 5 * K * K, false) && !m("size:medium", 200 * K * K, false));
    assert!(m("size:>10MB", 12 * K * K, false) && !m("size:>10MB", 10 * K * K, false));
}

#[test]
fn extensions_and_combinations() {
    let q = p("ext:.TXT ext:md;csv");
    assert_eq!(
        tests(&q),
        [Test::Ext(vec!["txt".into(), "md".into(), "csv".into()])]
    );
    let m = |name: &str, folder: bool| q.matches(name, name, || folder, || None, || None, || None);
    assert!(m("a.txt", false) && m("b.csv", false));
    assert!(!m("a.txt.bak", false) && !m("x.txt", true));
    let q = p("budget kind:document size:>1kb date:this year");
    assert_eq!(words(&q), ["budget"]);
    let ok = |name: &str, size: u64, d: i64| {
        q.matches(name, name, || false, || Some(size), || Some(d), || None)
    };
    assert!(ok("Budget 2026.xlsx", 4096, today()));
    assert!(!ok("Budget 2026.xlsx", 10, today()), "too small");
    assert!(!ok("Budget 2026.png", 4096, today()), "not a document");
    assert!(
        !ok("Budget 2026.xlsx", 4096, day(2025, 12, 31)),
        "last year"
    );
    assert!(!ok("Plan.xlsx", 4096, today()), "the word");
    // Only what a filter needs is asked for.
    let q = p("kind:folder");
    assert!(q.matches(
        "Docs",
        "Docs",
        || true,
        || panic!("size asked"),
        || panic!("date asked"),
        || panic!("contents asked")
    ));
}

#[test]
fn paths_read_metadata_from_disk() {
    let dir = std::env::temp_dir().join(format!("rexplorer-query-{}", std::process::id()));
    std::fs::create_dir_all(dir.join("sub")).unwrap();
    std::fs::write(dir.join("photo.jpg"), vec![0u8; 2048]).unwrap();
    let real = local_day(filetime(SystemTime::now())).unwrap();
    let q = |text: &str| Query::parse_at(text, real, 0);
    let checks = [
        q("photo kind:picture size:>1kb date:today").path_matches(&dir.join("photo.jpg")),
        !q("kind:picture date:yesterday").path_matches(&dir.join("photo.jpg")),
        q("kind:folder").path_matches(&dir.join("sub")),
        !q("kind:folder").path_matches(&dir.join("photo.jpg")),
        !q("kind:picture").path_matches(&dir.join("missing.jpg")),
        date_at("date:today", real, 0) == Some((real, real + 1)),
    ];
    std::fs::remove_dir_all(&dir).unwrap();
    assert_eq!(checks, [true; 6]);
}

#[test]
fn wildcards_match_the_whole_name() {
    let m = |q: &str, name: &str| nm(&p(q), name);
    assert!(m("*.pdf", "Report.PDF") && !m("*.pdf", "report.pdf.bak") && !m("*.pdf", "pdf"));
    assert!(m("repo*", "Report.txt") && !m("repo*", "my report.txt"));
    assert!(m("??.txt", "ab.txt") && !m("??.txt", "abc.txt") && !m("??.txt", "a.txt"));
    assert!(m("a*b*c", "aXbYc") && !m("a*b", "ac") && m("*", "") && m("re?ort", "report"));
    assert!(
        m("port", "report") && !m("port?", "report"),
        "without a wildcard: contained"
    );
    // The Name column may hide the extension: the file name answers too.
    let any = |q: &str, display: &str, file: &str| {
        p(q).matches(display, file, || false, || None, || None, || None)
    };
    assert!(any("*.pdf", "report", "report.pdf") && any("report.pdf", "report", "report.pdf"));
    assert!(!any("report.pdf", "report", "report.txt") && any("report", "report", "report.txt"));
    assert!(
        !glob(
            &format!("{}c", "a*".repeat(60)),
            &format!("{}b", "a".repeat(3000))
        ),
        "many stars stay fast"
    );
}

#[test]
fn or_and_not_with_precedence() {
    let m = |q: &str, name: &str| nm(&p(q), name);
    assert_eq!(
        p("a b OR c").groups,
        [vec![term(false, w("a"))], vec![term(false, w("b")), term(false, w("c"))]]
    );
    assert!(
        m("a b OR c", "ac") && m("a b OR c", "ab") && !m("a b OR c", "bc") && !m("a b OR c", "a")
    );
    assert_eq!(p("a OR b OR c").groups.len(), 1);
    assert_eq!(
        p("a AND b").groups,
        [vec![term(false, w("a"))], vec![term(false, w("b"))]],
        "AND is skipped"
    );
    assert!(m("cat NOT dog", "cat") && !m("cat NOT dog", "cat dog"));
    assert!(m("cat -dog", "cat") && !m("cat -dog", "cat dog"));
    assert!(m("a OR NOT b", "x") && !m("a OR NOT b", "b") && m("a OR NOT b", "ab"));
    assert!(m("NOT a NOT b", "c") && !m("NOT a NOT b", "b"));
    // Only capitals are operators.
    assert_eq!(
        words(&p("a or b and c not d")),
        ["a", "or", "b", "and", "c", "not", "d"]
    );
    // A quoted token is a word as typed.
    assert_eq!(words(&p(r#""-word""#)), ["-word"]);
    assert_eq!(words(&p(r#"a "OR" b"#)), ["a", "or", "b"]);
    assert_eq!(p(r#"a "NOT" b"#).groups.len(), 3);
    // An operator with nothing to act on is a word.
    assert_eq!(words(&p("OR a")), ["or", "a"]);
    assert_eq!(words(&p("a OR")), ["a", "or"]);
    assert_eq!(words(&p("AND a")), ["and", "a"]);
    assert_eq!(words(&p("a AND")), ["a", "and"]);
    assert_eq!(words(&p("a NOT")), ["a", "not"]);
    assert_eq!(words(&p("NOT")), ["not"]);
    assert_eq!(words(&p("- --x")), ["-", "--x"]);
    assert_eq!(p("-x").groups, [vec![term(true, w("x"))]]);
    assert_eq!(
        p("-name:x*").groups,
        [vec![term(true, Test::Name("x*".into()))]]
    );
    assert_eq!(p("a OR b").groups.len() + p("a b").groups.len(), 3);
}

#[test]
fn negated_filters_and_ext_groups() {
    assert_eq!(
        p("-ext:pdf").groups,
        [vec![term(true, Test::Ext(vec!["pdf".into()]))]]
    );
    assert!(
        mm("-ext:pdf", "a.txt", false)
            && !mm("-ext:pdf", "a.PDF", false)
            && mm("-ext:pdf", "dir", true)
    );
    assert!(!mm("NOT kind:picture", "a.png", false) && mm("NOT kind:picture", "a.txt", false));
    assert!(mm("ext:pdf OR ext:txt", "a.txt", false) && !mm("ext:pdf OR ext:txt", "a.md", false));
    // `ext:` terms outside an OR stay one "any of them" test.
    assert_eq!(
        p("ext:a ext:b").groups,
        [vec![term(false, Test::Ext(vec!["a".into(), "b".into()]))]]
    );
    assert_eq!(
        p("ext:a ext:b OR kind:folder").groups,
        [
            vec![term(false, Test::Ext(vec!["a".into()]))],
            vec![term(false, Test::Ext(vec!["b".into()])), term(false, Test::Kind(Kind::Folder))]
        ]
    );
    assert_eq!(p("-ext:a ext:b ext:c").groups.len(), 2);
}

#[test]
fn name_and_content_filters_in_both_languages() {
    assert_eq!(tests(&p("name:Report*")), [Test::Name("report*".into())]);
    assert_eq!(
        tests(&p("nombre:a filename:b")),
        [Test::Name("a".into()), Test::Name("b".into())]
    );
    assert_eq!(
        tests(&p(r#"content:"Terms of""#)),
        [Test::Content("terms of".into())]
    );
    assert_eq!(
        tests(&p("contenido:*invoice*")),
        [Test::Content("invoice".into())]
    );
    assert_eq!(tests(&p("contents:a*b?c")), [Test::Content("a b c".into())]);
    assert_eq!(tests(&p("-content:x")), [Test::Content("x".into())]);
    assert!(p("-content:x").groups[0][0].not);
    assert_eq!(
        words(&p("content:***")),
        ["content:***"],
        "nothing to look for: a word as typed"
    );
    assert_eq!(words(&p("content:")), ["content:"]);
    assert!(nm(&p("name:*.txt"), "a.txt") && !nm(&p("name:*.txt"), "a.txt.bak"));
    assert!(
        p("content:x").has_content() && !p("x").has_content() && p("content:x").reads_contents()
    );
}

#[test]
fn contents_are_read_last_and_once() {
    let asked = std::cell::Cell::new(0);
    let q = p("report content:budget content:2026");
    let run = |name: &str, text: &str| {
        q.matches(
            name,
            name,
            || false,
            || None,
            || None,
            || {
                asked.set(asked.get() + 1);
                Some(text.to_string())
            },
        )
    };
    assert!(
        !run("notes.txt", "budget 2026") && asked.get() == 0,
        "the name fails first: no read"
    );
    assert!(
        run("report.txt", "the budget for 2026") && asked.get() == 1,
        "two terms, one read"
    );
    assert!(!run("report.txt", "budget") && asked.get() == 2);
    let none = |q: &str| p(q).matches("a.bin", "a.bin", || false, || None, || None, || None);
    assert!(
        !none("content:x") && none("-content:x"),
        "an unreadable file has no text"
    );
}

#[test]
fn deep_words_also_look_in_contents() {
    let q = p("budget");
    let text = |q: &Query, name: &str, text: &'static str| {
        q.matches(name, name, || false, || None, || None, || Some(text.into()))
    };
    assert!(!text(&q, "notes.txt", "the budget"), "off: names only");
    let q = q.with_deep(true);
    assert!(text(&q, "notes.txt", "the budget") && !text(&q, "notes.txt", "x"));
    assert!(q.matches(
        "budget.txt",
        "budget.txt",
        || false,
        || None,
        || None,
        || panic!("the name was enough")
    ));
    assert!(q.reads_contents());
    let neg = p("-budget").with_deep(true);
    assert!(neg.matches(
        "a",
        "a",
        || false,
        || None,
        || None,
        || panic!("a negated word never reads")
    ));
    let wild = p("bud*").with_deep(true);
    assert!(
        !wild.reads_contents() && !text(&wild, "notes.txt", "budget"),
        "a wildcard is for names"
    );
}

#[test]
fn deep_words_are_tried_after_the_cheap_filters() {
    let q = p("foo ext:txt").with_deep(true);
    assert!(!q.matches(
        "bar.bin",
        "bar.bin",
        || false,
        || None,
        || None,
        || panic!("read before the extension")
    ));
    assert!(q.matches(
        "bar.txt",
        "bar.txt",
        || false,
        || None,
        || None,
        || Some("a foo b".into())
    ));
    assert!(!p("foo ext:txt").with_deep(false).matches(
        "bar.txt",
        "bar.txt",
        || false,
        || None,
        || None,
        || panic!("off: never read")
    ));
}

#[test]
fn name_verdict_decides_only_what_the_name_decides() {
    assert_eq!(p("a b").name_verdict("AB"), Some(true));
    assert_eq!(p("a b").name_verdict("a"), Some(false));
    assert_eq!(p("a kind:picture").name_verdict("a.jpg"), None);
    assert_eq!(p("a kind:picture").name_verdict("b.jpg"), Some(false));
    assert_eq!(p("a OR kind:picture").name_verdict("a"), Some(true));
    assert_eq!(p("b OR kind:picture").name_verdict("a"), None);
    assert_eq!(p("*.txt NOT old").name_verdict("a.txt"), Some(true));
    assert_eq!(p("content:x").name_verdict("a"), None);
    let deep = p("a").with_deep(true);
    assert_eq!(
        (deep.name_verdict("a.txt"), deep.name_verdict("b.txt")),
        (Some(true), None)
    );
}

#[test]
fn a_filter_picked_in_the_menu_replaces_the_one_of_its_family() {
    use Family::*;
    assert_eq!(
        with_filter("budget kind:picture", Kind, "document"),
        "budget kind:document"
    );
    assert_eq!(with_filter("", Size, "tiny"), "size:tiny");
    assert_eq!(with_filter("budget", Date, "today"), "budget date:today");
    // The Spanish keys and values are the same family.
    assert_eq!(with_filter("tipo:imagen x", Kind, "music"), "x kind:music");
    assert_eq!(
        with_filter("fecha:ayer x", Date, "this year"),
        "x date:this year"
    );
    // A date's following words go with it, whatever follows them stays as typed.
    assert_eq!(
        with_filter("a date:last week b", Date, "today"),
        "a b date:today"
    );
    assert_eq!(
        with_filter("date:this month", Date, "last year"),
        "date:last year"
    );
    assert_eq!(
        with_filter("a date:la semana pasada b", Date, "today"),
        "a b date:today"
    );
    // The others are left alone, comparisons and ranges of the family are replaced.
    assert_eq!(
        with_filter("kind:picture size:>1kb ext:jpg", Size, "empty"),
        "kind:picture ext:jpg size:empty"
    );
    assert_eq!(with_filter("size:1mb..2mb a", Size, "huge"), "a size:huge");
    // Every one of the family goes.
    assert_eq!(
        with_filter("kind:music a kind:video", Kind, "folder"),
        "a kind:folder"
    );
    // Not a filter of the family: a negated one, a quoted one, an unknown value, a plain word.
    assert_eq!(
        with_filter("-kind:picture", Kind, "video"),
        "-kind:picture kind:video"
    );
    assert_eq!(
        with_filter("\"kind:picture\" kind:banana", Kind, "video"),
        "\"kind:picture\" kind:banana kind:video"
    );
    assert_eq!(with_filter("sizeable", Size, "tiny"), "sizeable size:tiny");
    // The text a quoted phrase holds is not touched.
    assert_eq!(
        with_filter("\"two  spaces\" kind:music", Kind, "video"),
        "\"two  spaces\" kind:video"
    );
}

#[test]
fn picking_the_checked_filter_again_removes_it() {
    use Family::*;
    assert_eq!(without_filter("budget kind:picture", Kind), "budget");
    assert_eq!(without_filter("kind:picture", Kind), "");
    assert_eq!(
        without_filter("a date:this week b size:tiny", Date),
        "a b size:tiny"
    );
    assert_eq!(without_filter("plain", Kind), "plain");
    assert!(has_filter("x kind:picture", Kind, "picture"));
    assert!(
        has_filter("tipo:imágenes", Kind, "picture"),
        "an alias is the same filter"
    );
    assert!(has_filter("date:last week", Date, "last week"));
    assert!(!has_filter("date:last week", Date, "this week"));
    assert!(
        !has_filter("kind:picture", Size, "tiny")
            && !has_filter("x", Kind, "picture")
            && !has_filter("-kind:picture", Kind, "picture")
    );
}

#[test]
fn tokens_know_where_they_stand() {
    let t = token_spans("ab \"c d\"  e:\"f g\"");
    let seen: Vec<(&str, &str, bool)> = t
        .iter()
        .map(|(a, b, w, q)| (&"ab \"c d\"  e:\"f g\""[*a..*b], w.as_str(), *q))
        .collect();
    assert_eq!(
        seen,
        [("ab", "ab", false), ("\"c d\"", "c d", true), ("e:\"f g\"", "e:f g", false)]
    );
    assert_eq!(tokens("  x  ").len(), 1);
    assert!(tokens("\"\"").is_empty());
}

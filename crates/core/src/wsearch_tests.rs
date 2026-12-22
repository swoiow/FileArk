use super::*;

fn sql_of(root: &str, text: &str, pass: Pass) -> String {
    sql(root, &split(&Query::parse(text), pass).0)
}

#[test]
fn wsearch_sql_escapes_user_text() {
    assert_eq!(
        sql_of(r"C:\Users\o'neil\", "50%_[x]'; drop", Pass::Names),
        r"SELECT System.ItemUrl FROM SystemIndex WHERE SCOPE='file:C:\Users\o''neil' AND System.FileName LIKE '%50[%][_][[]x]'';%' AND System.FileName LIKE '%drop%'"
    );
    assert!(sql_of(r"C:\", "a", Pass::Names).contains(r"SCOPE='file:C:\'"));
    assert!(
        sql_of(r"C:\x", "kind:picture", Pass::Names).ends_with(r"SCOPE='file:C:\x'"),
        "filters only: every item, checked row by row"
    );
    assert_eq!(folder_url(r"C:\"), r"file:///C:\");
    assert_eq!(
        folder_url(r"C:\Users\me\AppData"),
        r"file:///C:\Users\me\AppData\"
    );
}

#[test]
fn wsearch_sql_for_each_kind_of_term() {
    let cond = |text: &str, pass: Pass| split(&Query::parse(text), pass).0;
    assert_eq!(
        cond("*.pdf", Pass::Names),
        ["System.FileName LIKE '%.pdf'"],
        "a wildcard: the whole name, no surrounding %"
    );
    assert_eq!(
        cond("re?ort_*", Pass::Names),
        ["System.FileName LIKE 're_ort[_]%'"]
    );
    assert_eq!(
        cond("name:a*b", Pass::Names),
        ["System.FileName LIKE 'a%b'"]
    );
    assert_eq!(
        cond("a OR b", Pass::Names),
        ["(System.FileName LIKE '%a%' OR System.FileName LIKE '%b%')"]
    );
    assert_eq!(
        cond("a NOT b", Pass::Names),
        ["System.FileName LIKE '%a%'", "NOT System.FileName LIKE '%b%'"]
    );
    assert_eq!(cond("-b*", Pass::Names), ["NOT System.FileName LIKE 'b%'"]);
    let (conditions, rest) = split(&Query::parse("a kind:picture ext:x OR b"), Pass::Names);
    assert_eq!(conditions, ["System.FileName LIKE '%a%'"]);
    assert_eq!(
        rest.groups.len(),
        2,
        "a group SQL cannot say whole is checked row by row, ORs and all"
    );
    let (conditions, rest) = split(&Query::parse("a kind:picture OR b"), Pass::Names);
    assert_eq!((conditions.len(), rest.groups.len()), (1, 1));
    // Contents pass: a word is its name or its contents; a content: term is contents.
    assert_eq!(
        cond("invoice", Pass::Contents),
        ["(System.FileName LIKE '%invoice%' OR CONTAINS(System.Search.Contents, '\"invoice*\"'))"]
    );
    assert_eq!(
        cond("content:\"terms of\"", Pass::Contents),
        ["CONTAINS(System.Search.Contents, '\"terms of*\"')"]
    );
    assert_eq!(
        cond("content:x OR name:y", Pass::Contents),
        ["(CONTAINS(System.Search.Contents, '\"x*\"') OR System.FileName LIKE '%y%')"]
    );
    assert_eq!(
        cond("-content:x", Pass::Contents),
        ["NOT CONTAINS(System.Search.Contents, '\"x*\"')"]
    );
    assert_eq!(
        cond("-invoice", Pass::Contents),
        ["NOT System.FileName LIKE '%invoice%'"],
        "a negated word is a name test"
    );
    assert_eq!(
        cond("inv*", Pass::Contents),
        ["System.FileName LIKE 'inv%'"],
        "a wildcard word is for names"
    );
    assert!(
        cond("content:x", Pass::Names).is_empty(),
        "contents in the names pass: left to the rows"
    );
}

#[test]
fn wsearch_contents_text_is_escaped_and_punctuation_stays_out() {
    let cond = |text: &str| split(&Query::parse(text), Pass::Contents).0;
    assert_eq!(
        cond("content:o'neil"),
        ["CONTAINS(System.Search.Contents, '\"o''neil*\"')"]
    );
    assert_eq!(
        cond("content:a%b_c[d"),
        ["CONTAINS(System.Search.Contents, '\"a%b_c[d*\"')"],
        "LIKE wildcards mean nothing in CONTAINS"
    );
    // A quote cannot end the phrase early.
    assert_eq!(
        contains("a\"b"),
        "CONTAINS(System.Search.Contents, '\"a b*\"')"
    );
    for plain in ["...", "-", "x", "@@", "+"] {
        let (conditions, _) = split(&Query::parse(plain), Pass::Contents);
        assert!(
            conditions.iter().all(|c| !c.contains("CONTAINS")),
            "{plain}: {conditions:?}"
        );
    }
    assert!(
        cond("ab").iter().all(|c| c.contains("CONTAINS"))
            && cond("é").iter().all(|c| c.contains("CONTAINS")),
        "two letters, or one that is not ASCII"
    );
    assert!(!contents_pass_useful(&Query::parse(
        "x -invoice kind:picture inv*"
    )));
    assert!(
        contents_pass_useful(&Query::parse("invoice"))
            && contents_pass_useful(&Query::parse("content:x"))
    );
    assert!(
        contents_pass_useful(&Query::parse("-content:x")),
        "a content: term in any form is asked"
    );
    assert!(
        names_pass_useful(&Query::parse("report"))
            && !names_pass_useful(&Query::parse("report content:x"))
    );
}

#[test]
fn wsearch_keeps_matches_strictly_below_root() {
    let rest = |text: &str| split(&Query::parse(text), Pass::Names).1;
    let q = rest("report");
    assert_eq!(
        classify(r"C:\Users\me", r"C:\Users\me\Docs\Report.txt", &q),
        Some(true)
    );
    assert_eq!(classify(r"C:\", r"C:\a\report.txt", &q), Some(true));
    assert_eq!(
        classify(r"C:\Users\me", r"C:\Users\meow\report.txt", &q),
        None,
        "a sibling with the same prefix"
    );
    assert_eq!(
        classify(
            r"C:\Users\me\Documentos",
            r"C:\Users\me\Documents\report.txt",
            &q
        ),
        None,
        "SCOPE resolved elsewhere"
    );
    assert_eq!(classify(r"C:\Users\me", r"C:\Users\me", &q), None);
    assert_eq!(
        classify(
            r"C:\Users\me",
            r"C:\Users\me\Docs\Report.txt",
            &rest("report kind:picture")
        ),
        Some(false),
        "the filters too"
    );
    // A group SQL could not say is checked on the row, by name here.
    let dir = std::env::temp_dir().join(format!("rexplorer-wsearch-rows-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let root = dir.display().to_string();
    let (hit, miss) = (dir.join("report.txt"), dir.join("other.txt"));
    std::fs::write(&hit, b"x").unwrap();
    std::fs::write(&miss, b"x").unwrap();
    let mixed = rest("report OR kind:picture");
    let got = [
        classify(&root, &hit.display().to_string(), &mixed),
        classify(&root, &miss.display().to_string(), &mixed),
    ];
    std::fs::remove_dir_all(&dir).unwrap();
    assert_eq!(got, [Some(true), Some(false)]);
}

#[test]
fn wsearch_row_path_comes_from_the_url() {
    // As the index gives them: `file:`, forward slashes, nothing escaped (measured on names with spaces, `#`, `%`,
    // `&`, `+`, `'`, `[` and accented letters; this index held no emoji, `;` or UNC path).
    let odd = "a b #1 %20 50% ñ é 😀 o'neil ;+&[x]";
    assert_eq!(
        url_path(&format!("file:C:/Users/me/Documentos/{odd}.txt")).as_deref(),
        Some(format!(r"C:\Users\me\Documentos\{odd}.txt").as_str())
    );
    assert_eq!(url_path("FILE:c:/x").as_deref(), Some(r"c:\x"));
    assert_eq!(url_path("file:///C:/x/y").as_deref(), Some(r"C:\x\y"));
    assert_eq!(
        url_path("file://server/share/a b.txt").as_deref(),
        Some(r"\\server\share\a b.txt")
    );
    for bad in [
        "",
        "file:",
        "file://server",
        "file:relative/x",
        "mapi://{S-1-5}/x",
        "csc://C:/x",
        "fil",
    ] {
        assert_eq!(url_path(bad), None, "{bad}");
    }
    // The row of a file in a moved Documents folder: its URL is below the searched folder, its display path is not.
    let q = split(&Query::parse("report"), Pass::Names).1;
    let row = url_path("file:C:/Users/me/Documentos/sub/report.txt").unwrap();
    assert_eq!(classify(r"C:\Users\me\Documentos", &row, &q), Some(true));
    assert_eq!(classify(r"C:\Users\me", &row, &q), Some(true));
}

#[test]
fn wsearch_contents_pass_does_not_check_the_name_again() {
    // The row's name holds no word: the index found it by its contents, and the SQL groups are trusted.
    let (conditions, rest) = split(&Query::parse("budget"), Pass::Contents);
    assert_eq!(conditions.len(), 1);
    assert_eq!(
        classify(r"C:\Users\me", r"C:\Users\me\Docs\notes.txt", &rest),
        Some(true)
    );
    let (_, rest) = split(&Query::parse("content:budget report"), Pass::Contents);
    assert_eq!(
        classify(r"C:\Users\me", r"C:\Users\me\Docs\notes.txt", &rest),
        Some(true)
    );
    // Whereas a group left out is still checked by its names.
    let (_, rest) = split(&Query::parse("budget kind:folder"), Pass::Contents);
    assert_eq!(
        classify(r"C:\Users\me", r"C:\Users\me\Docs\notes.txt", &rest),
        Some(false)
    );
}

#[test]
fn wsearch_names_the_folders_exclusion_rules_leave_out() {
    let fs = |dir: &str| -> Vec<String> {
        match dir.to_lowercase().as_str() {
            r"c:\users" => vec!["me".into(), "Public".into()],
            _ => Vec::new(),
        }
    };
    let appdata = r"file:///C:\Users\*\AppData\*";
    assert_eq!(
        expand(appdata, r"C:\Users\me", &fs),
        [r"C:\Users\me\AppData"]
    );
    assert_eq!(
        expand(appdata, r"C:\Users\", &fs),
        [r"C:\Users\me\AppData", r"C:\Users\Public\AppData"]
    );
    assert!(
        expand(appdata, r"C:\Users\me\AppData", &fs).is_empty(),
        "the root itself is not below it"
    );
    assert!(
        expand(r"file:///C:\Windows\*", r"C:\Users\me", &fs).is_empty(),
        "elsewhere"
    );
    assert!(
        expand(r"iehistory://{S-1-5}\", r"C:\Users\me", &fs).is_empty(),
        "not a file rule"
    );
    assert_eq!(
        expand(r"FILE:///c:\users\M*\appdata\*", r"C:\Users\me", &fs),
        [r"c:\users\me\appdata"]
    );
    assert!(
        glob("*.tmp", "A.TMP") && glob("a*b*c", "aXbYc") && !glob("a*b", "ac") && glob("*", "")
    );
    let dirs = vec![r"C:\a\b".to_string(), r"C:\A".into(), r"C:\a b".into(), r"c:\a".into()];
    assert_eq!(outermost(dirs), [r"C:\A", r"C:\a b"]);
}

#[test]
fn wsearch_query_finds_nothing_outside_root() {
    // Needs COM and the WSearch service; with the service off, open() fails and the caller walks instead.
    let _c = crate::com::ComInit::mta();
    let Ok(index) = Index::open() else { return };
    let root = std::env::temp_dir().join(format!("rexplorer-wsearch-{}", std::process::id()));
    let mut found = Vec::new();
    for pass in [Pass::Names, Pass::Contents] {
        let _ = index.query(
            &root.display().to_string(),
            &Query::parse("needle"),
            pass,
            &AtomicBool::new(false),
            &mut |p| found.extend(p),
        );
    }
    assert!(found.is_empty(), "{found:?}");
}

/// Run by hand against the real index: `REXPLORER_LIVE_ROOT=<folder> cargo test --release -p rexplorer-core --lib
/// wsearch_live -- --ignored --nocapture`. Prints counts and error codes only, never paths.
#[test]
#[ignore = "reads the machine's real index"]
fn wsearch_live_contents_and_negations() {
    let _c = crate::com::ComInit::mta();
    let index = Index::open().unwrap();
    let root = std::env::var("REXPLORER_LIVE_ROOT").unwrap();
    for (text, pass) in [
        ("the", Pass::Names),
        ("the", Pass::Contents),
        ("content:invoice", Pass::Contents),
        ("content:the -content:invoice", Pass::Contents),
        ("-content:invoice", Pass::Contents),
        ("the -name:*.txt", Pass::Names),
        ("*.pdf", Pass::Names),
        ("?.txt OR *.md", Pass::Names),
        ("the NOT a", Pass::Names),
    ] {
        let mut n = 0;
        let r = index.query(
            &root,
            &Query::parse(text),
            pass,
            &AtomicBool::new(false),
            &mut |p| n += p.len(),
        );
        eprintln!(
            "{pass:?} {text:?}: {n} rows, {}",
            r.map_or_else(|e| format!("error {:#x}", e.code().0), |()| "ok".into())
        );
    }
}

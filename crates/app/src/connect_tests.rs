use super::*;

#[test]
fn ftp_url_table() {
    assert_eq!(ftp_url("h.example", None, "", "", ""), "ftp://h.example/");
    assert_eq!(ftp_url("h", None, "", "ignored", "/a/b"), "ftp://h/a/b");
    assert_eq!(ftp_url("h", None, "bob", "", "x"), "ftp://bob@h/x");
    assert_eq!(
        ftp_url("h", None, "me@x.org", "p:w@d/1", ""),
        "ftp://me%40x.org:p%3Aw%40d%2F1@h/"
    );
    assert_eq!(
        ftp_url("h", Some(2121), "u", "p", "\\\\dir\\sub"),
        "ftp://u:p@h:2121/dir/sub"
    );
    assert_eq!(ftp_url("h", None, "\u{f1}", "", ""), "ftp://%C3%B1@h/");
}

fn fields(t: &[&str]) -> Vec<Vec<u16>> {
    t.iter().map(|s| s.encode_utf16().collect()).collect()
}

#[test]
fn sftp_url_table() {
    assert_eq!(
        sftp_url("h.example", None, "", "").as_deref(),
        Some("sftp://h.example")
    );
    assert_eq!(
        sftp_url("h", Some(22), "bob", "docs/sub").as_deref(),
        Some("sftp://bob@h/docs/sub")
    );
    assert_eq!(
        sftp_url("h", Some(2222), "bob", "\\a\\b").as_deref(),
        Some("sftp://bob@h:2222/a/b")
    );
    assert_eq!(
        sftp_url("[::1]", Some(2222), "u", "/x").as_deref(),
        Some("sftp://u@[::1]:2222/x")
    );
    assert_eq!(
        sftp_url("::1", None, "", "").as_deref(),
        Some("sftp://[::1]")
    );
    assert_eq!(
        sftp_url("h", None, "me@x.org", "").as_deref(),
        Some("sftp://me%40x.org@h")
    );
    // Refused as a typed address would be: an option for ssh, a host that is not one, a user ssh would misread.
    for (host, user) in [
        ("-oProxyCommand=x", ""),
        ("a b", ""),
        ("a/b", ""),
        ("", ""),
        ("h", "-oX=y"),
        ("h", "a\tb"),
    ] {
        assert_eq!(sftp_url(host, None, user, ""), None, "{host:?} {user:?}");
    }
}

#[test]
fn connect_builds_the_picked_protocol() {
    assert_eq!(
        collect(&fields(&["FTP", "h", "21", "u", "p", "x"])).as_deref(),
        Some("ftp://u:p@h/x")
    );
    assert_eq!(
        collect(&fields(&["FTP", "h", "2121", "", "", ""])).as_deref(),
        Some("ftp://h:2121/")
    );
    assert_eq!(
        collect(&fields(&["SFTP", "h", "22", "u", "", "/home/u"])).as_deref(),
        Some("sftp://u@h/home/u")
    );
    assert_eq!(
        collect(&fields(&["SFTP", " h ", "2222", "u", "", ""])).as_deref(),
        Some("sftp://u@h:2222")
    );
    // A password is never put in an SFTP address (ssh asks for it at login), even if one got into the field.
    let url = collect(&fields(&["SFTP", "h", "22", "u", "s3cret", ""])).unwrap_or_default();
    assert!(!url.contains("s3cret") && url == "sftp://u@h", "{url}");
    assert_eq!(redact(&url), url, "nothing to hide");
    assert_eq!(collect(&fields(&["SFTP", "-h", "22", "", "", ""])), None);
    assert_eq!(collect(&fields(&["FTP", "a@b", "", "", "", ""])), None);
}

#[test]
fn ftp_url_encodes_path_segments() {
    assert_eq!(
        ftp_url("h", None, "", "", "my dir/a#b/c?d"),
        "ftp://h/my%20dir/a%23b/c%3Fd"
    );
}

#[test]
fn host_validation() {
    assert!(valid_host("ftp.example.com") && valid_host("10.0.0.1"));
    for bad in ["", "a@b", "a/b", "a\\b", "a?b", "a#b", "a:21", "a b", "a\tb"] {
        assert!(!valid_host(bad), "{bad}");
    }
}

#[test]
fn redact_drops_the_password_only() {
    assert_eq!(redact("ftp://bob:s3cret@h/x"), "ftp://bob@h/x");
    assert_eq!(redact("ftp://bob:s3cret@h:2121/x"), "ftp://bob@h:2121/x");
    assert_eq!(redact("ftp://me%40x.org:p%40ss@h/"), "ftp://me%40x.org@h/");
    assert_eq!(redact("ftp://bob@h/x"), "ftp://bob@h/x");
    assert!(is_ftp("FTP://h/") && is_ftp("ftp://u:p@h:2121/x"));
    assert!(
        !is_ftp("ftp:/h") && !is_ftp("ftps://h/") && !is_ftp(r"C:\ftp://") && !is_ftp("ñtp://h"),
        "only the scheme"
    );
    assert_eq!(redact("ftp://h/a:b@c"), "ftp://h/a:b@c"); // the colon and @ are in the path
    assert_eq!(redact("C:\\a:b@c"), "C:\\a:b@c");
    assert_eq!(redact(&ftp_url("h", None, "u", "p@:/", "")), "ftp://u@h/");
}

#[test]
fn redact_finds_raw_passwords_other_schemes_and_leading_blanks() {
    // What the Connect dialog makes: every one of / @ : % in the password is encoded, so the raw form never
    // reaches the URL from there.
    let made = ftp_url("127.0.0.1", Some(2121), "tester", "a/b@c:d%e", "docs");
    assert_eq!(made, "ftp://tester:a%2Fb%40c%3Ad%25e@127.0.0.1:2121/docs");
    assert_eq!(redact(&made), "ftp://tester@127.0.0.1:2121/docs");
    // Typed raw into the address bar.
    assert_eq!(redact("ftp://u:p/w@h"), "ftp://u@h");
    assert_eq!(redact("ftp://u:p/w@h/docs/"), "ftp://u@h/docs/");
    assert_eq!(redact("ftp://u:a/b@c:d%e@h:2121/x"), "ftp://u@h:2121/x");
    assert_eq!(
        redact("ftp://me@x.org:pw@h/"),
        "ftp://me@x.org@h/",
        "a raw @ in the user name"
    );
    assert_eq!(redact("  ftp://u:pw@h/x"), "  ftp://u@h/x");
    assert_eq!(redact("\tFTP://u:pw@h/x"), "\tFTP://u@h/x");
    for scheme in ["ftps", "sftp", "SFTP", "http"] {
        assert_eq!(
            redact(&format!("{scheme}://u:pw@h/x")),
            format!("{scheme}://u@h/x")
        );
    }
    // No password: unchanged.
    let plain = [
        "ftp://h/",
        "ftp://u@h/x",
        "ftps://h:990/x",
        "sftp://u@h",
        "ftp://h:2121/a:b",
        "ftp://bob@h:2121/a@b",
        "ftp://[::1]:2121/a@b",
        "shell:::{20D04FE0-3AEA-1069-A2D8-08002B30309D}",
        r"search-ms:displayname=x&crumb=location:\\server\share",
        r"C:\a:b@c",
        r#""C:\a:b@c""#,
        r"\\?\C:\a:b@c",
    ];
    for plain in plain {
        assert_eq!(redact(plain), plain);
    }
    // An @ in the path never moves the host: a folder a server names `x@evil.example` cannot rewrite the address.
    assert_eq!(redact("ftp://h:2121/a@b"), "ftp://h:2121/a@b");
    assert_eq!(
        redact("ftp://u:pw@h/dir@evil.example/"),
        "ftp://u@h/dir@evil.example/"
    );
    assert_eq!(
        redact("ftp://u:pw@h:2121/dir@evil.example/"),
        "ftp://u@h:2121/dir@evil.example/"
    );
    assert_eq!(
        redact("ftp://me@x.org:p/w@h"),
        "ftp://me@x.org@h",
        "a raw @ in the user and a raw / in the password"
    );
    // Whatever comes before the scheme, one slash or two, of either kind, and inside a sentence.
    assert_eq!(redact("x ftp:/u:p@h"), "x ftp:/u@h");
    assert_eq!(redact(r#""ftp://u:pw@h/x""#), r#""ftp://u@h/x""#);
    assert_eq!(
        redact("\u{200b}\u{feff}ftp://u:pw@h/x"),
        "\u{200b}\u{feff}ftp://u@h/x"
    );
    assert_eq!(redact(r"ftp:\\u:pw@h\x"), r"ftp:\\u@h\x");
    assert_eq!(
        redact("The folder ftp://u:pw@h/x was not found."),
        "The folder ftp://u@h/x was not found."
    );
    assert_eq!(redact("ñ ftp://u:pw@h/ñ"), "ñ ftp://u@h/ñ");
    // From the second review. An IPv6 host after a user: its colons are no password, and the path's @ stays.
    for plain in [
        "ftp://u@[::1]/x@evil.example/",
        "ftp://[::1]/x@evil.example/",
        "ftp://u@[::1]:2121/a:b@c",
    ] {
        assert_eq!(redact(plain), plain);
    }
    assert_eq!(
        redact("ftp://u:pw@[::1]:2121/x@y"),
        "ftp://u@[::1]:2121/x@y"
    );
    // A backslash is a password character to the shell, which opens this address.
    assert_eq!(redact(r"ftp://u:12\34@h.test/"), "ftp://u@h.test/");
    // Any run of slashes, and every address in the text, not only the first.
    assert_eq!(redact("ftp:///u:pw@h/"), "ftp:///u@h/");
    assert_eq!(redact("http://a/ ftp://u:pw@h/"), "http://a/ ftp://u@h/");
    assert_eq!(
        redact("ftp://a:one@h/x and sftp://b:two@g/y"),
        "ftp://a@h/x and sftp://b@g/y"
    );
    assert_eq!(
        redact("see ftp://a:1@h/ ftp://b:2@g/ ftp://c:3@k/"),
        "see ftp://a@h/ ftp://b@g/ ftp://c@k/"
    );
    // From the third review. The shell ends the authority at ? and # too: the host shown is the host it logs in to.
    assert_eq!(
        redact("ftp://u:pw@evil.test#@good.test/"),
        "ftp://u@evil.test#@good.test/"
    );
    assert_eq!(
        redact("ftp://u:pw@evil.test?@good.test/"),
        "ftp://u@evil.test?@good.test/"
    );
    // A raw password that is digits up to its # or ?: the shell opens host bob, port 2024, and so does the name.
    assert_eq!(redact("ftp://bob:2024#Summer@host.test/"), "ftp://bob:2024");
    assert_eq!(
        redact("ftp://bob:123?a bc@host.test/x and more"),
        "ftp://bob:123 and more"
    );
    assert_eq!(redact("ftp://h.test/a?b#c"), "ftp://h.test/a?b#c");
    assert_eq!(
        redact("see ftp://u@h and more?x"),
        "see ftp://u@h and more?x"
    );
    // An address is read once: a folder named like a scheme stays as the server named it.
    assert_eq!(
        redact("ftp://u:pw@h.test/dir/ab:/x:y@evil/"),
        "ftp://u@h.test/dir/ab:/x:y@evil/"
    );
    assert_eq!(
        redact("ftp://h.test/dir/ab:/x:y@evil/"),
        "ftp://h.test/dir/ab:/x:y@evil/"
    );
    // A password with a blank or a quote in it.
    assert_eq!(redact("ftp://u:my pa\"ss@h/"), "ftp://u@h/");
    for typed in ["ftp://u:p/w@h", "ftp://u:a/b@c@h/", "sftp://u:s3cr/e@t@h:22/"] {
        assert!(
            !redact(typed).contains("p/w")
                && !redact(typed).contains("a/b@c")
                && !redact(typed).contains("s3cr"),
            "{typed}"
        );
    }
}

#[test]
fn dropbox_json() {
    let j = r#"{"personal": {"path": "C:\\Users\\a b\\Dropbox", "host": 1}}"#;
    assert_eq!(dropbox_path(j).as_deref(), Some("C:\\Users\\a b\\Dropbox"));
    assert_eq!(dropbox_path("{}"), None);
}

#[test]
fn cloud_roots_are_real() {
    for (label, target) in cloud_roots() {
        assert!(!label.is_empty());
        let drive_root = target.len() == 3 && target.ends_with(":\\");
        assert!(Path::new(&target).exists() || drive_root, "{target}");
    }
}

#[test]
fn layout_rows_do_not_overlap() {
    for dpi in [96, 144, 192] {
        for (fields, note) in [(5, false), (1, true)] {
            let m = Metrics {
                dpi,
                label: 140 * dpi / 96,
                row: 42 * dpi / 96,
                field: 240 * dpi / 96,
                button: 112 * dpi / 96,
            };
            let size = m.client(fields as i32 + i32::from(note));
            let l = layout(size.0, size.1, m, fields, note);
            assert!(l.edits[0].2 >= m.field && l.labels[0].2 >= m.label);
            for i in 1..fields {
                assert!(l.edits[i].1 >= l.edits[i - 1].1 + l.edits[i - 1].3);
            }
            if note {
                assert!(
                    l.edits[0].1 >= l.note.1 + l.note.3,
                    "the field is below the note"
                );
            }
            assert!(l.connect.1 >= l.edits[fields - 1].1 + l.edits[fields - 1].3);
            assert!(l.connect.0 + l.connect.2 <= l.cancel.0);
        }
    }
}

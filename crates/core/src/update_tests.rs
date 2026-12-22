use super::*;

#[test]
fn versions() {
    assert_eq!(parse_version("1.2.3"), Some([1, 2, 3]));
    assert_eq!(parse_version("v0.10.0"), Some([0, 10, 0]));
    assert_eq!(parse_version("2"), Some([2, 0, 0]));
    for bad in [
        "",
        "v",
        ".",
        "1..2",
        "1.2.3.4",
        "1.2.3-rc1",
        "1.2.3+b",
        "+1.2.3",
        "-1.0.0",
        " 1.2.3",
        "1.2.x",
        "V1.2.3",
        "99999999999.0.0",
        "1.\u{661}.0",
    ] {
        assert_eq!(parse_version(bad), None, "{bad:?}");
    }
}

#[test]
fn only_a_newer_version_counts() {
    assert_eq!(newer([0, 1, 5], "0.1.4"), Some("0.1.5".into()));
    assert_eq!(newer([1, 0, 0], "0.9.9"), Some("1.0.0".into()));
    assert_eq!(newer([0, 2, 0], "0.10.0"), None, "numeric, not text, order");
    assert_eq!(newer([0, 1, 4], "0.1.4"), None);
    assert_eq!(newer([0, 1, 3], "0.1.4"), None);
    assert_eq!(newer([9, 9, 9], "junk"), None);
    // A release candidate is told about its release, not about older ones.
    assert_eq!(newer([1, 0, 0], "1.0.0-rc.1"), Some("1.0.0".into()));
    assert_eq!(newer([0, 2, 0], "1.0.0-rc.1"), None);
    assert_eq!(newer([1, 0, 0], "1.0.0"), None);
}

#[test]
fn pre_releases_order_as_semver() {
    let v = |s| parse_current(s).unwrap_or_else(|| panic!("{s}"));
    let order = [
        "0.2.0",
        "1.0.0-alpha",
        "1.0.0-alpha.1",
        "1.0.0-rc.1",
        "1.0.0-rc.2",
        "1.0.0-rc.10",
        "1.0.0",
        "1.0.1-rc.1",
        "1.0.1",
    ];
    for w in order.windows(2) {
        assert!(v(w[0]) < v(w[1]), "{} < {}", w[0], w[1]);
    }
    assert_eq!(
        v("1.0.0+build.5"),
        v("1.0.0"),
        "build metadata does not count"
    );
    assert!(
        parse_current(env!("CARGO_PKG_VERSION")).is_some(),
        "this build's own version parses"
    );
    for bad in ["1.0.0-", "1.0.0-rc..1", "1.0.0-rc!", "-rc.1", "1.0.x-rc.1"] {
        assert_eq!(parse_current(bad), None, "{bad:?}");
    }
}

#[test]
fn latest_release_bodies() {
    assert_eq!(
        parse_latest(br#"{"url":"x","tag_name": "v1.2.3","name":"1.2.3"}"#),
        Some([1, 2, 3])
    );
    assert_eq!(
        parse_latest(b"{\"tag_name\"\n:\t\"0.2.0\"}"),
        Some([0, 2, 0])
    );
    // Hostile or broken bodies.
    let bad: [&[u8]; 12] = [
        b"",
        b"\"tag_name\"",
        b"{\"tag_name\": 123}",
        b"{\"tag_name\": \"v1.2.3",
        b"{\"tag_name\": \"v1.2.3-rc1\"}",
        b"{\"tag_name\": \"../../evil\"}",
        b"{\"tag_name\": \"https://evil.example/1.2.3\"}",
        b"{\"tag_name\": \"\"}",
        br#"{"body":"say \"tag_name\": \"9.9.9\" here"}"#,
        b"{\"tag_name\": \"\xff\xfe\"}",
        b"<html>rate limited</html>",
        b"{\"tag_name\" \"1.0.0\"}",
    ];
    for body in bad {
        assert_eq!(
            parse_latest(body),
            None,
            "{:?}",
            String::from_utf8_lossy(body)
        );
    }
    // Invalid UTF-8 elsewhere in the body does not hide the tag.
    assert_eq!(
        parse_latest(b"{\"body\":\"\xff\",\"tag_name\":\"1.0.0\"}"),
        Some([1, 0, 0])
    );
}

#[test]
fn the_install_question_is_asked_only_on_a_new_interactive_install() {
    assert_eq!(setup(None, false, false), Setup::Ask);
    assert_eq!(
        setup(None, true, false),
        Setup::Keep,
        "--quiet asks nothing and keeps the setting"
    );
    assert_eq!(
        setup(None, false, true),
        Setup::Keep,
        "an update asks nothing and keeps the setting"
    );
    assert_eq!(
        setup(None, true, true),
        Setup::Keep,
        "Update now's own install"
    );
    for (quiet, installed) in [(false, false), (true, false), (false, true), (true, true)] {
        assert_eq!(setup(Some(true), quiet, installed), Setup::Set(true));
        assert_eq!(setup(Some(false), quiet, installed), Setup::Set(false));
    }
}

#[test]
fn a_releases_exe_and_its_url_come_from_the_numbers() {
    let arch = if cfg!(target_arch = "aarch64") {
        "arm64"
    } else {
        "x64"
    };
    assert_eq!(asset_name([1, 2, 3]), format!("rexplorer-1.2.3-{arch}.exe"));
    assert_eq!(
        release_path([1, 0, 10], SUMS),
        "/CodingDiego/rexplorer/releases/download/v1.0.10/SHA256SUMS.txt"
    );
    assert_eq!(
        release_path([0, 2, 0], &asset_name([0, 2, 0])),
        format!("/CodingDiego/rexplorer/releases/download/v0.2.0/rexplorer-0.2.0-{arch}.exe")
    );
    // Anything but a plain version is refused before any request.
    let asked = std::cell::Cell::new(false);
    let fetch = |_: &str, _: usize| {
        asked.set(true);
        Err(Failure::Download)
    };
    for bad in ["", "1.0.0-rc.1", "../../x", "1.0.0/../../evil", "https://evil.example/1.0.0"] {
        assert_eq!(install_release(bad, fetch), Err(Failure::Verify), "{bad:?}");
    }
    assert!(!asked.get());
}

#[test]
fn sha256sums_is_read_strictly() {
    let (a, b) = ("ab".repeat(32), "0F".repeat(32));
    let want_a = [0xab; 32];
    let name = "rexplorer-1.2.3-x64.exe";
    let ok = |t: &str| sum_of(t.as_bytes(), name);
    assert_eq!(ok(&format!("{a}  {name}\n")), Ok(want_a));
    assert_eq!(ok(&format!("{a}  {name}")), Ok(want_a), "no final newline");
    assert_eq!(
        ok(&format!("{a} *{name}\n")),
        Ok(want_a),
        "binary-mode marker"
    );
    assert_eq!(
        ok(&format!("{b}  x.zip\r\n{a}  {name}\r\n")),
        Ok(want_a),
        "CRLF, as Set-Content writes it"
    );
    assert_eq!(
        ok(&format!(
            "{b}  x.zip\n{b}  rexplorer-1.2.3-x64/rexplorer.exe\n"
        )),
        Err(Failure::NotPublished),
        "listed only in a folder"
    );
    assert_eq!(
        ok(&format!("{a}  rexplorer-1.2.3-arm64.exe\n")),
        Err(Failure::NotPublished),
        "another build's exe"
    );
    assert_eq!(
        ok(&format!("{a}  sub/{name}\n")),
        Err(Failure::NotPublished),
        "a path in the name is another file"
    );
    for bad in [
        format!("{}  {name}\n", &a[..62]),
        format!("{a}x  {name}\n"),
        format!("{a}{name}\n"),
        format!("{a}  \n"),
        format!("{a}  {name}\n{b}  {name}\n"),
        format!("{a}  {name}\n{a}  {name}\n"),
        format!("{a}  x.zip\n\n{a}  {name}\n"),
        format!("{a}  {name} extra\n"),
        format!("+{}  {name}\n", &a[1..]),
        format!("{}  {name}\n", "g".repeat(64)),
        format!("{a}  {name}\0\n"),
        format!("{}\u{e9}{}  {name}\n", &a[..10], &a[12..]),
        String::new(),
        "<html>not found</html>".into(),
    ] {
        assert_eq!(ok(&bad), Err(Failure::Verify), "{bad:?}");
    }
    assert_eq!(sum_of(b"\xff\xfe", name), Err(Failure::Verify));
}

#[test]
fn sha256_of_known_bytes() {
    let hex = |h: [u8; 32]| h.iter().map(|b| format!("{b:02x}")).collect::<String>();
    assert_eq!(
        hex(sha256(b"").unwrap()),
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
    );
    assert_eq!(
        hex(sha256(b"abc").unwrap()),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
}

/// A minimal PE header: MZ, e_lfanew, the signature, Machine and Characteristics.
fn pe(machine: u16, characteristics: u16) -> Vec<u8> {
    let mut b = vec![0u8; 0x80 + 24];
    b[..2].copy_from_slice(b"MZ");
    b[0x3c..0x40].copy_from_slice(&0x80u32.to_le_bytes());
    b[0x80..0x84].copy_from_slice(b"PE\0\0");
    b[0x84..0x86].copy_from_slice(&machine.to_le_bytes());
    b[0x96..0x98].copy_from_slice(&characteristics.to_le_bytes());
    b
}

#[test]
fn only_an_exe_for_this_machine_passes() {
    assert!(is_exe_for(&pe(0x8664, 0x0022), 0x8664));
    assert!(is_exe_for(&pe(0xAA64, 0x0022), 0xAA64));
    assert!(
        !is_exe_for(&pe(0xAA64, 0x0022), 0x8664),
        "another architecture"
    );
    assert!(!is_exe_for(&pe(0x014c, 0x0102), 0x8664), "x86");
    assert!(!is_exe_for(&pe(0x8664, 0x2022), 0x8664), "a DLL");
    assert!(
        !is_exe_for(&pe(0x8664, 0x0020), 0x8664),
        "not marked executable"
    );
    let mut zm = pe(0x8664, 0x0022);
    zm[0] = b'Z';
    assert!(!is_exe_for(&zm, 0x8664));
    let mut far = pe(0x8664, 0x0022);
    far[0x3c..0x40].copy_from_slice(&u32::MAX.to_le_bytes());
    assert!(!is_exe_for(&far, 0x8664), "e_lfanew past the end");
    assert!(
        !is_exe_for(&pe(0x8664, 0x0022)[..0x90], 0x8664),
        "cut short"
    );
    assert!(!is_exe_for(b"", 0x8664));
    let me = std::fs::read(std::env::current_exe().unwrap()).unwrap();
    assert!(
        is_exe_for(&me, ARCH.1),
        "this test exe is one for this machine"
    );
}

#[test]
fn a_body_over_its_cap_fails_whole() {
    // `read` hands out `total` bytes in chunks of up to 1000.
    let reader = |total: usize| {
        let mut left = total;
        move |buf: &mut [u8]| {
            let n = left.min(1000).min(buf.len());
            buf[..n].fill(7);
            left -= n;
            Some(n)
        }
    };
    let later = Instant::now() + DEADLINE;
    assert_eq!(
        read_capped(reader(5000), 5000, later).map(|b| b.len()),
        Some(5000),
        "exactly the cap"
    );
    assert_eq!(
        read_capped(reader(5001), 5000, later),
        None,
        "one byte more is a failure, not a cut"
    );
    assert_eq!(read_capped(reader(0), 5000, later), Some(vec![]));
    assert_eq!(
        read_capped(|_: &mut [u8]| None, 5000, later),
        None,
        "a read error"
    );
    assert_eq!(
        read_capped(|b: &mut [u8]| Some(b.len() + 1), usize::MAX, later),
        None,
        "a count past the buffer"
    );
    // A body that trickles in, a byte per read, ends at the deadline however small it is.
    let until = Instant::now() + Duration::from_millis(50);
    let trickle = |b: &mut [u8]| {
        std::thread::sleep(Duration::from_millis(5));
        b[0] = 1;
        Some(1)
    };
    assert_eq!(
        read_capped(trickle, usize::MAX, until),
        None,
        "past the deadline"
    );
    assert!(Instant::now() < until + Duration::from_secs(1));
    assert_eq!(
        read_capped(reader(10), 5000, Instant::now()),
        None,
        "a deadline already passed"
    );
    // install_release refuses what a fetch returns over its cap too, before hashing or running anything.
    let big =
        |path: &str, cap: usize| Ok(vec![0u8; if path.ends_with(SUMS) { cap + 1 } else { 0 }]);
    assert_eq!(install_release("1.2.3", big), Err(Failure::Download));
    let name = asset_name([1, 2, 3]);
    let sums = format!("{}  {name}\n", "00".repeat(32));
    let exe = |path: &str, cap: usize| {
        Ok(if path.ends_with(SUMS) {
            sums.clone().into_bytes()
        } else {
            vec![0u8; cap + 1]
        })
    };
    assert_eq!(install_release("1.2.3", exe), Err(Failure::Download));
    assert_eq!((MAX_SUMS, MAX_EXE), (64 << 10, 64 << 20));
}

#[test]
fn a_release_without_the_exe_or_a_wrong_one_installs_nothing() {
    let name = asset_name([1, 2, 3]);
    let me = std::fs::read(std::env::current_exe().unwrap()).unwrap();
    let hex = |h: [u8; 32]| h.iter().map(|b| format!("{b:02x}")).collect::<String>();
    let other = hex(sha256(b"something else").unwrap());
    let cases: [(String, Vec<u8>, Failure); 4] = [
        // 1.0.0's list: zips and folder paths only, so no request for an exe.
        (
            format!(
                "{other}  rexplorer-1.2.3-x64.zip\r\n{other}  rexplorer-1.2.3-x64/rexplorer.exe\r\n"
            ),
            vec![],
            Failure::NotPublished,
        ),
        (format!("{other}  {name}\n"), me.clone(), Failure::Verify),
        (
            format!("{}  {name}\n", hex(sha256(b"MZ not a PE").unwrap())),
            b"MZ not a PE".to_vec(),
            Failure::Verify,
        ),
        (
            format!("{}  {name}\n", hex(sha256(&me).unwrap())),
            vec![],
            Failure::NotPublished,
        ),
    ];
    for (i, (sums, exe, want)) in cases.into_iter().enumerate() {
        let got = install_release("1.2.3", |path: &str, _| {
            if path.ends_with(SUMS) {
                Ok(sums.clone().into_bytes())
            } else if exe.is_empty() {
                // The exe's own 404, as for releases up to 1.1.0.
                assert!(
                    i == 3,
                    "case {i}: the exe is never asked for when the list lacks it"
                );
                Err(Failure::NotPublished)
            } else {
                Ok(exe.clone())
            }
        });
        assert_eq!(got, Err(want), "case {i}");
    }
}

/// One real, read-only request (run by hand): v1.0.0's SHA256SUMS.txt through `download`, redirect included.
#[test]
#[ignore]
fn live_sha256sums_of_1_0_0() {
    let body = download(&release_path([1, 0, 0], SUMS), MAX_SUMS).unwrap();
    let text = String::from_utf8(body.clone()).unwrap();
    println!("{text}");
    for zip in ["rexplorer-1.0.0-x64.zip", "rexplorer-1.0.0-arm64.zip"] {
        assert!(sum_of(&body, zip).is_ok(), "{zip} listed");
    }
    assert_eq!(
        sum_of(&body, &asset_name([1, 0, 0])),
        Err(Failure::NotPublished),
        "1.0.0 has no bare exe"
    );
}

#[test]
fn update_now_never_offers_an_older_version_than_the_installed_one() {
    assert_eq!(is_newer("1.2.0", "1.1.0"), Some(true));
    assert_eq!(
        is_newer("1.2.0", "1.2.0-rc.1"),
        Some(true),
        "the release after its candidate"
    );
    assert_eq!(is_newer("1.1.0", "1.2.0"), Some(false));
    assert_eq!(is_newer("1.1.0", "1.1.0"), Some(false));
    assert_eq!(
        is_newer("1.1.0", "1.2.0-rc.1"),
        Some(false),
        "a newer pre-release is installed"
    );
    assert_eq!(is_newer("1.1.0", ""), None);
    assert_eq!(is_newer("1.1.0", "junk"), None);
    assert_eq!(is_newer("1.1.0-rc.1", "1.0.0"), None);
}

#[test]
fn a_check_lasts_a_day() {
    let now = SystemTime::now();
    assert!(fresh(now - Duration::from_secs(3600), now));
    assert!(!fresh(now - DAY, now));
    assert!(
        !fresh(now + Duration::from_secs(60), now),
        "a stamp from the future is stale"
    );
}

#[test]
fn a_fresh_stamp_answers_without_asking() {
    let d = std::env::temp_dir().join(format!("rexplorer-update-{}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    // Just written, so fresh: none of these reach the network.
    std::fs::write(d.join(STAMP), "9.9.9\n").unwrap();
    assert_eq!(check(&d, "0.1.4"), Some("9.9.9".into()));
    assert_eq!(check(&d, "9.9.9"), None);
    for junk in ["", "https://evil.example", "1.0.0-rc1"] {
        std::fs::write(d.join(STAMP), junk).unwrap();
        assert_eq!(check(&d, "0.1.4"), None, "{junk:?}");
    }
    let _ = std::fs::remove_dir_all(&d);
}

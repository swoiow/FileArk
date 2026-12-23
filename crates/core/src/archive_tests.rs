use super::*;

#[test]
fn usable_matches_unrars_fallback_name() {
    assert_eq!(
        usable("dir?\\re*port<>|\"\u{1}.txt"),
        "dir_\\re_port_____.txt"
    );
    assert_eq!(usable("plain name.txt"), "plain name.txt");
}

fn crc32(data: &[u8]) -> u32 {
    let mut c = !0u32;
    for &b in data {
        c ^= b as u32;
        for _ in 0..8 {
            c = if c & 1 != 0 {
                (c >> 1) ^ 0xEDB88320
            } else {
                c >> 1
            };
        }
    }
    !c
}

fn vint(mut v: u64) -> Vec<u8> {
    let mut o = Vec::new();
    loop {
        let b = (v & 0x7F) as u8;
        v >>= 7;
        if v == 0 {
            o.push(b);
            return o;
        }
        o.push(b | 0x80);
    }
}

fn header(body: &[u8]) -> Vec<u8> {
    let mut after = vint(body.len() as u64);
    after.extend_from_slice(body);
    let mut h = crc32(&after).to_le_bytes().to_vec();
    h.extend(after);
    h
}

fn fixture(dir: &Path) -> PathBuf {
    fixture_named(dir, "docs/a.txt")
}

/// A one-file RAR5 archive whose entry is `name` holding "hello".
fn fixture_named(dir: &Path, name: &str) -> PathBuf {
    std::fs::create_dir_all(dir).unwrap();
    let name = name.as_bytes();
    let mut f = vec![2, 0x02];
    for v in [5, 0, 5, 0x20, 0, 0, name.len() as u64] {
        f.extend(vint(v));
    }
    f.extend_from_slice(name);
    let mut rar = vec![0x52, 0x61, 0x72, 0x21, 0x1A, 0x07, 0x01, 0x00];
    rar.extend(header(&[1, 0, 0]));
    rar.extend(header(&f));
    rar.extend_from_slice(b"hello");
    rar.extend(header(&[5, 0, 0]));
    let p = dir.join("t.rar");
    std::fs::write(&p, rar).unwrap();
    p
}

fn tmp(tag: &str) -> PathBuf {
    std::env::temp_dir().join(format!("rexplorer-archive-{}-{tag}", std::process::id()))
}

/// A RAR5 member: a stored file, or a link entry (redirection record: 1 Unix symlink, 2 Windows symlink,
/// 3 junction) to `target`, `dir` saying the target is a directory.
enum M<'a> {
    File(&'a str, &'a [u8]),
    Link(&'a str, u64, &'a str, bool),
}

fn rar_of(dir: &Path, members: &[M]) -> PathBuf {
    std::fs::create_dir_all(dir).unwrap();
    let mut rar = vec![0x52, 0x61, 0x72, 0x21, 0x1A, 0x07, 0x01, 0x00];
    rar.extend(header(&[1, 0, 0]));
    for m in members {
        let (name, data, extra, attr) = match m {
            M::File(name, data) => (*name, *data, Vec::new(), 0x20),
            M::Link(name, kind, target, is_dir) => {
                let mut rec = vec![5];
                for v in [*kind, u64::from(*is_dir), target.len() as u64] {
                    rec.extend(vint(v));
                }
                rec.extend_from_slice(target.as_bytes());
                let mut extra = vint(rec.len() as u64);
                extra.extend(rec);
                (*name, &[][..], extra, if *is_dir { 0x10 } else { 0x20 })
            }
        };
        let mut f = vec![2, if extra.is_empty() { 0x02 } else { 0x01 }];
        if extra.is_empty() {
            f.extend(vint(data.len() as u64));
        } else {
            f.extend(vint(extra.len() as u64));
        }
        for v in [0, data.len() as u64, attr, 0, 0, name.len() as u64] {
            f.extend(vint(v));
        }
        f.extend_from_slice(name.as_bytes());
        f.extend(extra);
        rar.extend(header(&f));
        rar.extend_from_slice(data);
    }
    rar.extend(header(&[5, 0, 0]));
    let p = dir.join("t.rar");
    std::fs::write(&p, rar).unwrap();
    p
}

/// Every path below `root`, links included (not followed).
fn tree(root: &Path) -> Vec<(String, bool)> {
    let mut out = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(&d).into_iter().flatten().flatten() {
            let p = e.path();
            let link = is_link(&p);
            out.push((p.strip_prefix(root).unwrap().display().to_string(), link));
            if !link && p.is_dir() {
                stack.push(p);
            }
        }
    }
    out.sort();
    out
}

#[test]
fn dos_names_and_dotted_steps_never_land_anywhere() {
    let dir = tmp("dosnames");
    let rar = rar_of(
        &dir.join("src"),
        &[
            M::File("a/.. /.. /evil1.txt", b"x"),
            M::File(".. /evil2.txt", b"x"),
            M::File("a/... /evil3.txt", b"x"),
            M::File("CON", b"x"),
            M::File("con.txt", b"x"),
            M::File("COM1.jpg", b"x"),
            M::File("d/lpt3/x.txt", b"x"),
            M::File("CONIN$", b"x"),
            M::File("notes.txt.", b"x"),
            M::File("trail ", b"x"),
            M::File("ok.txt", b"fine"),
        ],
    );
    let names: Vec<String> = list(&rar).unwrap().into_iter().map(|e| e.path).collect();
    let out = dir.join("out").join("deep");
    let all = extract_all(&rar, &out, &|| false);
    let one = ["a/.. /.. /evil1.txt", "CON", "COM1.jpg", "notes.txt."]
        .map(|n| extract(&rar, n, &out.join("one")).is_err());
    let written = tree(&dir.join("out"));
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(names, ["ok.txt"], "listed: only the safe member");
    assert_eq!(
        all.unwrap_err().to_string(),
        crate::i18n::trf("err.extract_kept", &[("count", &10)])
    );
    assert_eq!(one, [true; 4]);
    assert_eq!(
        written,
        [("deep".to_string(), false), (r"deep\ok.txt".to_string(), false)],
        "nothing else, anywhere"
    );
}

#[test]
fn link_entries_are_never_left_behind() {
    let dir = tmp("links");
    let rar = rar_of(
        &dir.join("src"),
        &[
            M::File("ok.txt", b"fine"),
            M::File("sub/inner.txt", b"in"),
            M::Link("jabs", 3, r"\??\C:\Windows", true),
            M::Link("x/jup", 3, r"..\..\..", true),
            M::Link("srel", 2, r"..\outside.txt", false),
            M::Link("usafe", 1, "ok.txt", false),
            M::Link("jsafe", 3, "sub", true),
            M::File("x/jup/evil.txt", b"x"),
            M::File("jsafe/through.txt", b"t"),
        ],
    );
    std::fs::write(dir.join("outside.txt"), b"mine").unwrap();
    let out = dir.join("out").join("deep");
    let all = extract_all(&rar, &out, &|| false);
    let one = extract(&rar, "usafe", &out.join("one"));
    let written = tree(&dir.join("out"));
    let outside = std::fs::read(dir.join("outside.txt")).unwrap();
    let evil = ["evil.txt", r"out\evil.txt", r"src\evil.txt"].map(|p| dir.join(p).exists());
    let _ = std::fs::remove_dir_all(&dir);
    // All five links: the ones unrar refuses quietly and the ones it makes and we remove.
    assert_eq!(
        all.unwrap_err().to_string(),
        crate::i18n::trf("err.extract_kept", &[("count", &5)])
    );
    assert!(one.is_err());
    assert!(
        written.iter().all(|(_, link)| !link),
        "no link stays: {written:?}"
    );
    assert!(
        written.iter().all(|(p, _)| p.starts_with("deep")),
        "{written:?}"
    );
    assert!(
        written.iter().any(|(p, _)| p == r"deep\ok.txt")
            && written.iter().any(|(p, _)| p == r"deep\sub\inner.txt")
    );
    assert_eq!(outside, b"mine");
    assert_eq!(evil, [false; 3]);
}

fn fixture_copy(name: &str, tag: &str) -> PathBuf {
    let dir = tmp(tag);
    std::fs::create_dir_all(&dir).unwrap();
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests").join("fixtures").join(name);
    let p = dir.join(name);
    std::fs::copy(src, &p).unwrap();
    p
}

fn pw(s: &str) -> Password {
    Password::from_wide(s.encode_utf16().collect())
}

#[test]
fn encrypted_members_ask_for_the_password_and_take_only_the_right_one() {
    let rar = fixture_copy("enc-files.rar", "encfiles");
    let dir = rar.parent().unwrap().to_path_buf();
    let names: Vec<String> = list(&rar).unwrap().into_iter().map(|e| e.path).collect();
    let plain = extract(&rar, "readme.txt", &dir.join("a")).map(|p| std::fs::read(p).unwrap());
    let missing = extract(&rar, "secret.txt", &dir.join("b"));
    let all_missing = extract_all(&rar, &dir.join("none"), &|| false);
    set_password(&rar, pw("not it"));
    let all_wrong = extract_all(&rar, &dir.join("none"), &|| false);
    let none_written = !dir.join("none").join("readme.txt").exists();
    set_password(&rar, pw("not it"));
    let wrong = extract(&rar, "secret.txt", &dir.join("c"));
    let after_wrong = extract(&rar, "secret.txt", &dir.join("d"));
    set_password(&rar, pw("rexplorer-pw"));
    let right = extract(&rar, "secret.txt", &dir.join("e")).map(|p| std::fs::read(p).unwrap());
    let all = extract_all(&rar, &dir.join("all"), &|| false);
    let all_secret = std::fs::read(dir.join("all").join("secret.txt"));
    forget_password(&rar);
    let forgotten = extract(&rar, "secret.txt", &dir.join("f"));
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(
        names,
        ["readme.txt", "secret.txt"],
        "the names are not encrypted"
    );
    assert_eq!(plain.unwrap(), b"plain");
    assert_eq!(missing.unwrap_err(), ArchiveError::PasswordMissing);
    assert_eq!(
        (all_missing.unwrap_err(), all_wrong.unwrap_err()),
        (ArchiveError::PasswordMissing, ArchiveError::PasswordWrong)
    );
    assert!(
        none_written,
        "Extract all asks before writing the plain member"
    );
    assert_eq!(wrong.unwrap_err(), ArchiveError::PasswordWrong);
    assert_eq!(
        after_wrong.unwrap_err(),
        ArchiveError::PasswordMissing,
        "a refused password is forgotten"
    );
    assert_eq!(right.unwrap(), b"top secret\r\n");
    assert!(all.is_ok(), "{all:?}");
    assert_eq!(all_secret.unwrap(), b"top secret\r\n");
    assert_eq!(forgotten.unwrap_err(), ArchiveError::PasswordMissing);
}

#[test]
fn encrypted_headers_ask_before_listing() {
    let rar = fixture_copy("enc-headers.rar", "encheaders");
    let dir = rar.parent().unwrap().to_path_buf();
    let missing = list(&rar);
    set_password(&rar, pw("contrasena"));
    let wrong = list(&rar);
    set_password(&rar, pw("contraseña"));
    let names = list(&rar).map(|l| l.into_iter().map(|e| e.path).collect::<Vec<_>>());
    let data = extract(&rar, r"docs\hidden.txt", &dir.join("x")).map(|p| std::fs::read(p).unwrap());
    // Not forget_passwords: tests run side by side and share the store.
    forget_password(&rar);
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(missing.unwrap_err(), ArchiveError::PasswordMissing);
    assert_eq!(wrong.unwrap_err(), ArchiveError::PasswordWrong);
    // "ñ" goes through the ANSI code page: on one without it the password cannot be typed (see with_archive).
    let mut acp = [0u8; 8];
    let mut lost = windows::core::BOOL(0);
    unsafe { WideCharToMultiByte(CP_ACP, 0, &[0xF1], Some(&mut acp), None, Some(&mut lost)) };
    if lost.as_bool() {
        return;
    }
    assert_eq!(
        names.unwrap(),
        [r"docs\hidden.txt", "docs"],
        "the member, then its synthesized folder"
    );
    assert_eq!(data.unwrap(), b"hidden name, hidden data");
}

#[test]
fn passwords_are_wiped() {
    let mut v = vec![1u16, 2, 3];
    wipe(&mut v);
    assert_eq!(v, [0, 0, 0]);
}

#[test]
fn only_the_first_volume_opens() {
    assert!(first_volume(VolumeInfo::None).is_ok() && first_volume(VolumeInfo::First).is_ok());
    assert_eq!(
        first_volume(VolumeInfo::Subsequent).unwrap_err().to_string(),
        crate::i18n::tr("err.rar_middle_volume")
    );
}

/// The set under tests/fixtures/multivol, made by WinRAR 7.23's `rar a -v1k -m0 -ep set.rar first.bin note.txt
/// last.bin` (1500 and 900 seeded random bytes and one line of text): `first.bin` runs from part 1 into part 2,
/// `note.txt` sits in part 2 and `last.bin` runs from part 2 into part 3. unrar cannot write archives.
fn multivol(tag: &str, skip: Option<&str>) -> PathBuf {
    let from = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/multivol");
    let dir = tmp(tag);
    std::fs::create_dir_all(&dir).unwrap();
    for part in ["set.part1.rar", "set.part2.rar", "set.part3.rar"] {
        if Some(part) != skip {
            std::fs::copy(from.join(part), dir.join(part)).unwrap();
        }
    }
    dir
}

#[test]
fn a_solid_archive_is_told_apart() {
    // solid.rar: two text files packed with WinRAR's `rar a -s`.
    let fx = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
    assert!(is_solid(&fx.join("solid.rar")));
    assert!(!is_solid(&fx.join("multivol/set.part1.rar")));
    assert!(!is_solid(&fx.join("no-such.rar")));
}

#[test]
fn multi_volume_set_lists_and_extracts_across_volumes() {
    let dir = multivol("mv-ok", None);
    let rar = dir.join("set.part1.rar");
    let mut files: Vec<(String, u64)> = list(&rar)
        .unwrap()
        .into_iter()
        .filter(|e| !e.is_dir)
        .map(|e| (e.path, e.size))
        .collect();
    files.sort();
    let x = extract_all(&rar, &dir.join("out"), &|| false);
    let written: Vec<Option<u64>> = files
        .iter()
        .map(|(p, _)| std::fs::metadata(dir.join("out").join(p)).ok().map(|m| m.len()))
        .collect();
    let _ = std::fs::remove_dir_all(&dir);
    x.unwrap();
    let names: Vec<&str> = files.iter().map(|(p, _)| p.as_str()).collect();
    assert_eq!(names, ["first.bin", "last.bin", "note.txt"]);
    assert_eq!(
        files[0].1, 1500,
        "first.bin's size, read across parts 1 and 2"
    );
    assert_eq!(
        written,
        files.iter().map(|f| Some(f.1)).collect::<Vec<_>>(),
        "every member is whole, first.bin and last.bin cross a volume"
    );
}

#[test]
fn multi_volume_middle_or_missing_volume_fails_clearly() {
    let dir = multivol("mv-bad", None);
    let middle = dir.join("set.part2.rar");
    let (l, x) = (
        list(&middle),
        extract_all(&middle, &dir.join("o1"), &|| false),
    );
    let wrote = dir.join("o1").exists();
    let _ = std::fs::remove_dir_all(&dir);
    let want = crate::i18n::tr("err.rar_middle_volume");
    assert_eq!(l.unwrap_err().to_string(), want);
    assert_eq!(x.unwrap_err().to_string(), want);
    assert!(!wrote, "nothing written");

    // Sizes come from the whole set: listing the set with a gap fails too.
    let whole =
        list(&Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/multivol/set.part1.rar"))
            .unwrap();
    let dir = multivol("mv-gap", Some("set.part2.rar"));
    let rar = dir.join("set.part1.rar");
    let (l, x) = (list(&rar), extract_all(&rar, &dir.join("out"), &|| false));
    let left: Vec<(String, u64)> = tree(&dir.join("out"))
        .into_iter()
        .filter_map(|(p, _)| {
            std::fs::metadata(dir.join("out").join(&p))
                .ok()
                .filter(|m| m.is_file())
                .map(|m| (p, m.len()))
        })
        .collect();
    let _ = std::fs::remove_dir_all(&dir);
    let missing = crate::i18n::tr("err.rar_volume_missing");
    assert_eq!(l.unwrap_err().to_string(), missing);
    assert_eq!(x.unwrap_err().to_string(), missing);
    for (p, n) in left {
        assert!(
            whole.iter().any(|e| e.path.eq_ignore_ascii_case(&p) && e.size == n),
            "no partial file: {p}"
        );
    }
}

#[test]
fn list_and_children() {
    let dir = tmp("list");
    let entries = list(&fixture(&dir)).unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    assert!(entries.iter().any(|e| e.path == "docs" && e.is_dir));
    assert!(entries.iter().any(|e| e.path == "docs\\a.txt" && e.size == 5));
    let root = children(&entries, "");
    assert_eq!(root.len(), 1);
    assert_eq!(root[0].name, "docs");
    let docs = children(&entries, "DOCS");
    assert_eq!(docs.len(), 1);
    assert_eq!(docs[0].name, "a.txt");
}

#[test]
fn extract_single_file() {
    let dir = tmp("extract");
    let rar = fixture(&dir);
    let out = extract(&rar, "docs\\a.txt", &dir.join("out")).unwrap();
    let text = std::fs::read_to_string(&out).unwrap();
    let missing = extract(&rar, "nope", &dir.join("out2")).is_err();
    let not_empty = extract(&rar, "docs\\a.txt", &dir.join("out")).is_err();
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(text, "hello");
    assert_eq!(
        out,
        dir.join("out").join("docs").join("a.txt"),
        "at the member's own path"
    );
    assert!(missing && not_empty);
}

#[test]
fn hard_link_and_copy_members_reach_no_other_file() {
    let dir = tmp("hardlinks");
    // Relative targets: before the base-path form, unrar resolved them against the working directory (the crate).
    let one = rar_of(
        &dir.join("one"),
        &[M::Link("hl", 4, "Cargo.toml", false), M::Link("cp", 5, "Cargo.toml", false)],
    );
    let refused = ["hl", "cp"].map(|n| extract(&one, n, &dir.join("x").join(n)).is_err());
    let left = tree(&dir.join("x"));
    let all = rar_of(
        &dir.join("all"),
        &[
            M::File("ok.txt", b"fine"),
            M::Link("hl", 4, "mine.txt", false),
            M::Link("hl2", 4, "ok.txt", false),
        ],
    );
    let out = dir.join("out");
    std::fs::create_dir_all(&out).unwrap();
    std::fs::write(out.join("mine.txt"), b"mine").unwrap();
    let kept = extract_all(&all, &out, &|| false);
    let written = tree(&out);
    let singles = ["mine.txt", "ok.txt"].map(|n| single_file(&out.join(n)));
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(refused, [true; 2]);
    assert!(
        left.iter().all(|(p, _)| !p.contains('\\')),
        "nothing inside the folders: {left:?}"
    );
    assert!(single_file(Path::new("Cargo.toml")));
    assert_eq!(
        kept.unwrap_err().to_string(),
        crate::i18n::trf("err.extract_kept", &[("count", &2)])
    );
    assert_eq!(
        written,
        [("mine.txt".to_string(), false), ("ok.txt".to_string(), false)]
    );
    assert_eq!(singles, [true; 2]);
}

#[test]
fn escaping_entries() {
    assert!(escapes("..\\..\\x") && escapes("a\\..\\b") && escapes(".."));
    assert!(escapes("C:x") && escapes("C:\\Windows\\x") && escapes("a.txt:stream"));
    assert!(!escapes("a\\..b\\c") && !escapes("docs\\a.txt"));
    for bad in [
        ".. ",
        "a\\.. \\b",
        "...",
        "a\\.\\b",
        "a\\\\b",
        "a.txt.",
        "a ",
        "CON",
        "con.txt",
        "Aux .log",
        "COM1.jpg",
        "x\\lpt9",
        "COM¹",
        "CONIN$",
        "nul",
    ] {
        assert!(escapes(bad), "{bad:?}");
    }
    for good in [
        "CONSOLE.txt",
        "COM10.txt",
        "COMX",
        "lpt",
        "..b",
        "a..b",
        "a. b",
        ".gitignore",
        "café\\ñ.txt",
    ] {
        assert!(!escapes(good), "{good:?}");
    }
}

#[test]
fn extract_all_never_replaces_or_escapes() {
    let dir = tmp("conflict");
    let out = dir.join("out");
    // A file already at the target keeps its content, and the call says so.
    std::fs::create_dir_all(out.join("docs")).unwrap();
    std::fs::write(out.join("docs").join("a.txt"), "mine").unwrap();
    let kept = extract_all(&fixture(&dir), &out, &|| false);
    let mine = std::fs::read_to_string(out.join("docs").join("a.txt"));
    // An entry that climbs out of the target is not written anywhere, and the call says so.
    let evil = fixture_named(&dir.join("evil"), "../escaped.txt");
    let escaped = extract_all(&evil, &out.join("deep"), &|| false);
    let outside = out.join("escaped.txt").exists() || dir.join("evil").join("escaped.txt").exists();
    let _ = std::fs::remove_dir_all(&dir);
    assert!(kept.is_err());
    assert_eq!(mine.unwrap(), "mine");
    assert!(escaped.is_err() && !outside);
}

#[test]
fn extract_one_never_escapes() {
    // The thumbnail and preview path extracts single members: an entry that climbs out is never found, so never written.
    let dir = tmp("one-evil");
    let evil = fixture_named(&dir.join("evil"), "../escaped.txt");
    let out = dir.join("evil").join("out");
    let refused = extract(&evil, "../escaped.txt", &out).is_err()
        && extract(&evil, "..\\escaped.txt", &out).is_err();
    let outside = dir.join("evil").join("escaped.txt").exists() || out.join("escaped.txt").exists();
    let _ = std::fs::remove_dir_all(&dir);
    assert!(refused && !outside);
}

#[test]
fn extracted_files_inherit_the_zone_stream() {
    let dir = tmp("motw");
    let rar = fixture(&dir);
    let stream = |p: &Path| format!("{}:Zone.Identifier", p.display());
    std::fs::write(stream(&rar), "[ZoneTransfer]\r\nZoneId=3\r\n").unwrap();
    let one = extract(&rar, "docs\\a.txt", &dir.join("one")).unwrap();
    extract_all(&rar, &dir.join("all"), &|| false).unwrap();
    let z1 = std::fs::read_to_string(stream(&one));
    let z2 = std::fs::read_to_string(stream(&dir.join("all").join("docs").join("a.txt")));
    let _ = std::fs::remove_dir_all(&dir);
    assert!(z1.unwrap().contains("ZoneId=3"));
    assert!(z2.unwrap().contains("ZoneId=3"));
}

#[test]
fn members_written_before_a_failure_keep_the_zone_stream() {
    // Every volume is there (a missing one fails before anything is written), but the last member's data is
    // damaged in the last volume: the two members before it are written, then the extraction fails.
    let dir = multivol("mv-motw", None);
    let last = dir.join("set.part3.rar");
    let mut bytes = std::fs::read(&last).unwrap();
    let mid = bytes.len() / 2;
    bytes[mid] ^= 0xFF;
    std::fs::write(&last, bytes).unwrap();
    let rar = dir.join("set.part1.rar");
    let stream = |p: &Path| format!("{}:Zone.Identifier", p.display());
    std::fs::write(stream(&rar), "[ZoneTransfer]\r\nZoneId=3\r\n").unwrap();
    let x = extract_all(&rar, &dir.join("out"), &|| false);
    let left: Vec<(String, bool)> = tree(&dir.join("out"))
        .into_iter()
        .map(|(p, _)| dir.join("out").join(p))
        .filter(|p| p.is_file())
        .map(|p| {
            (
                p.display().to_string(),
                std::fs::read_to_string(stream(&p)).is_ok_and(|z| z.contains("ZoneId=3")),
            )
        })
        .collect();
    let _ = std::fs::remove_dir_all(&dir);
    assert!(x.is_err(), "the last member is damaged");
    assert_eq!(
        left.len(),
        2,
        "the members before the damaged one are out, and it is not: {left:?}"
    );
    assert!(left.iter().all(|(_, marked)| *marked), "{left:?}");
}

#[test]
fn a_name_unrar_writes_elsewhere_never_replaces_a_file() {
    let dir = tmp("rewritten");
    let rar = rar_of(
        &dir.join("src"),
        &[
            M::File("//srv/share/mine.txt", b"evil"),
            M::File("/lead.txt", b"evil"),
            M::File("a\nb/x.txt", b"x"),
            M::File("ok.txt", b"fine"),
        ],
    );
    let out = dir.join("out");
    std::fs::create_dir_all(&out).unwrap();
    for f in ["mine.txt", "lead.txt"] {
        std::fs::write(out.join(f), b"mine").unwrap();
    }
    let names: Vec<String> = list(&rar).unwrap().into_iter().map(|e| e.path).collect();
    let all = extract_all(&rar, &out, &|| false);
    let one = extract(&rar, "srv\\share\\mine.txt", &dir.join("one"));
    let kept = ["mine.txt", "lead.txt"].map(|f| std::fs::read(out.join(f)).unwrap());
    let written = tree(&out);
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(
        names,
        ["ok.txt"],
        "listed: only the member unrar writes under the name shown"
    );
    assert_eq!(
        all.unwrap_err().to_string(),
        crate::i18n::trf("err.extract_kept", &[("count", &3)])
    );
    assert!(one.is_err());
    assert_eq!(
        kept,
        [b"mine".to_vec(), b"mine".to_vec()],
        "the files that were there are untouched"
    );
    assert_eq!(
        written.len(),
        3,
        "the two old files and ok.txt: {written:?}"
    );
}

#[test]
fn dos_time_round_trip() {
    let dos = ((2024 - 1980) << 25) | (3 << 21) | (5 << 16) | (14 << 11) | (30 << 5);
    let t = dos_time_to_systemtime(dos).unwrap();
    assert_eq!(t.duration_since(UNIX_EPOCH).unwrap().as_secs(), 1709649000);
    assert!(dos_time_to_systemtime(0).is_none());
}

#[test]
fn is_rar_case_insensitive() {
    assert!(is_rar(Path::new("a.RAR")));
    assert!(!is_rar(Path::new("a.zip")));
}

#[test]
fn fuzz_member_paths_never_escape_the_destination() {
    for seed in 0..500 {
        fuzz_check(&crate::fuzz::Rng::new(seed).text(crate::fuzz::TOKENS, 20));
    }
}

#[test]
fn archive_error_text_is_the_message_shown() {
    assert_eq!(
        ArchiveError::PasswordMissing.to_string(),
        crate::i18n::tr("err.password_missing")
    );
    assert_eq!(
        ArchiveError::PasswordWrong.to_string(),
        crate::i18n::tr("err.password_wrong")
    );
    assert_eq!(ArchiveError::Failed("boom".into()).to_string(), "boom");
}

#[test]
fn junction_below_the_chosen_root_is_refused_but_the_root_chain_resolves() {
    let dir = tmp("junction-boundary");
    let rar = rar_of(
        &dir.join("src"),
        &[M::File("docs/a.txt", b"evil"), M::File("ok.txt", b"good")],
    );
    let mklink = |link: &Path, target: &Path| {
        let made = std::process::Command::new("cmd.exe")
            .args(["/c", "mklink", "/J"])
            .arg(link)
            .arg(target)
            .output()
            .is_ok_and(|o| o.status.success());
        assert!(made, "mklink /J {} failed", link.display());
    };
    // Below the chosen root: a pre-existing junction where a member directory belongs fails closed and
    // its target is untouched; the plain member beside it still lands.
    let outside = dir.join("outside");
    let out = dir.join("out");
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::create_dir_all(&out).unwrap();
    let junction = out.join("docs");
    mklink(&junction, &outside);
    let result = extract_all(&rar, &out, &|| false);
    assert_eq!(
        result.unwrap_err().to_string(),
        crate::i18n::trf("err.extract_kept", &[("count", &1)])
    );
    assert!(!outside.join("a.txt").exists());
    assert_eq!(std::fs::read(out.join("ok.txt")).unwrap(), b"good");
    assert!(is_link(&junction));
    assert!(ensure_directory(&out, &junction).is_err(), "below the root");
    assert!(
        !cached_file(&out, &junction.join("a.txt"), 4),
        "a cache hit never reads through a junction below the root"
    );
    // Cache use below a cache root is the same: the per-archive directory and member directories must
    // be plain, so a junction planted at either name is refused without touching its target.
    let cache = dir.join("cache");
    std::fs::create_dir_all(&cache).unwrap();
    let planted = cache.join("per-archive");
    mklink(&planted, &outside);
    assert!(extract_to_cache(&rar, r"docs\a.txt", &cache, &planted).is_err());
    assert!(std::fs::read_dir(&outside).unwrap().next().is_none());
    std::fs::remove_dir(&planted).unwrap();
    std::fs::create_dir_all(cache.join("per-archive")).unwrap();
    mklink(&cache.join("per-archive").join("docs"), &outside);
    assert!(extract_to_cache(&rar, r"docs\a.txt", &cache, &cache.join("per-archive")).is_err());
    assert!(std::fs::read_dir(&outside).unwrap().next().is_none());
    std::fs::remove_dir(cache.join("per-archive").join("docs")).unwrap();
    // The root chain itself resolves: the destination the user picked may be a junction (or sit under
    // one, as a cloud folder does), and extraction lands in its target.
    let chosen_target = dir.join("chosen-target");
    std::fs::create_dir_all(&chosen_target).unwrap();
    let chosen = dir.join("chosen");
    mklink(&chosen, &chosen_target);
    let landed = extract(&rar, r"docs\a.txt", &chosen).unwrap();
    assert_eq!(std::fs::read(&landed).unwrap(), b"evil");
    assert_eq!(
        std::fs::read(chosen_target.join("docs").join("a.txt")).unwrap(),
        b"evil",
        "written through the chosen junction, into its target"
    );
    assert!(
        cached_file(&chosen, &landed, 4),
        "the root chain may resolve"
    );
    extract_all(&rar, &chosen.join("nested"), &|| false).unwrap();
    assert_eq!(
        std::fs::read(chosen_target.join("nested").join("ok.txt")).unwrap(),
        b"good",
        "a destination under a junction ancestor resolves too"
    );
    // A temp cache root that is itself a junction resolves the same way.
    let cache_target_dir = dir.join("cache-target");
    std::fs::create_dir_all(&cache_target_dir).unwrap();
    let cache_root = dir.join("cache-root");
    mklink(&cache_root, &cache_target_dir);
    let cached =
        extract_to_cache(&rar, "ok.txt", &cache_root, &cache_root.join("per-archive")).unwrap();
    assert_eq!(std::fs::read(&cached).unwrap(), b"good");
    assert!(cache_target_dir.join("per-archive").join("ok.txt").exists());
    // Cleanup is stricter than extraction: a junction at the cache directory's own name is never
    // emptied through, even though extracting into it as a chosen root would resolve.
    cleanup_directory(&chosen);
    assert!(is_link(&chosen), "cache cleanup must not enter a link");
    assert!(chosen_target.join("docs").join("a.txt").exists());
    for link in [&junction, &chosen, &cache_root] {
        std::fs::remove_dir(link).unwrap();
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn staged_publish_never_replaces_a_file_appearing_after_the_check() {
    let dir = tmp("publish-race");
    let rar = fixture(&dir);
    let out = dir.join("out");
    let _root = directory_chain(&out, &out, true).unwrap();
    let (target, _parents) = destination(&out, &out, r"docs\a.txt").unwrap();
    let stage = Stage::new(&out, &out).unwrap();
    let staged = stage.0.join(r"docs\a.txt");
    std::fs::create_dir_all(staged.parent().unwrap()).unwrap();
    std::fs::write(&staged, b"hello").unwrap();
    std::fs::write(&target, b"mine").unwrap();
    assert!(publish(&rar, &out, &stage, r"docs\a.txt", 5, &target).is_err());
    assert_eq!(std::fs::read(&target).unwrap(), b"mine");
    let stage_path = stage.0.clone();
    drop(stage);
    assert!(!stage_path.exists());
    drop(_parents);
    drop(_root);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn cached_file_refuses_hard_links_and_wrong_size() {
    let dir = tmp("cache-hardlink");
    std::fs::create_dir_all(&dir).unwrap();
    let actual = dir.join("actual.txt");
    let alias = dir.join("alias.txt");
    std::fs::write(&actual, b"hello").unwrap();
    assert!(cached_file(&dir, &actual, 5));
    assert!(!cached_file(&dir, &actual, 4));
    std::fs::hard_link(&actual, &alias).unwrap();
    assert!(!cached_file(&dir, &actual, 5));
    assert!(!cached_file(&dir, &alias, 5));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn cache_names_cannot_alias_unrars_fallback() {
    let root = Path::new(r"C:\cache");
    assert_eq!(
        cache_target(root, "report_.txt"),
        Some(root.join("report_.txt"))
    );
    assert!(cache_target(root, "report?.txt").is_none());
    assert!(cache_target(root, "../outside.txt").is_none());
    assert_eq!(
        member_target(root, "report?.txt"),
        Some(root.join("report_.txt")),
        "explicit extract may use the known fallback spelling, but cache keys may not"
    );
}

#[test]
fn extraction_retirement_preserves_publication_and_skips_later_members() {
    let dir = tmp("cancel-between-members");
    let rar = rar_of(
        &dir,
        &[M::File("first.txt", b"complete"), M::File("second.txt", b"not started")],
    );
    let dest = dir.join("out");
    let result = extract_all(&rar, &dest, &|| dest.join("first.txt").is_file());
    assert_eq!(result, Err(ArchiveError::Cancelled));
    assert_eq!(std::fs::read(dest.join("first.txt")).unwrap(), b"complete");
    assert!(!dest.join("second.txt").exists());
    assert_eq!(
        std::fs::read_dir(&dest).unwrap().count(),
        1,
        "no partial stage"
    );
    let later = dir.join("not-created");
    assert_eq!(
        extract_all(&rar, &later, &|| true),
        Err(ArchiveError::Cancelled)
    );
    assert!(!later.exists());
    let _ = std::fs::remove_dir_all(&dir);
}

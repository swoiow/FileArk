use std::io::{PipeReader, PipeWriter};

use super::*;

// ---- a fake server: replies built here, hostile on purpose ----

fn framed(raw: &[u8]) -> Vec<u8> {
    let mut v = (raw.len() as u32).to_be_bytes().to_vec();
    v.extend_from_slice(raw);
    v
}

fn pkt(t: u8, id: u32, body: &[u8]) -> Vec<u8> {
    let mut raw = vec![t];
    raw.extend_from_slice(&id.to_be_bytes());
    raw.extend_from_slice(body);
    framed(&raw)
}

fn status(id: u32, code: u32) -> Vec<u8> {
    let mut b = code.to_be_bytes().to_vec();
    b.extend(string(b"msg"));
    b.extend(string(b""));
    pkt(101, id, &b)
}

fn attrs(perm: u32, size: u64) -> Vec<u8> {
    let mut b = 5u32.to_be_bytes().to_vec(); // SIZE | PERMISSIONS
    b.extend_from_slice(&size.to_be_bytes());
    b.extend_from_slice(&perm.to_be_bytes());
    b
}

fn names(id: u32, list: &[(&[u8], u32, u64)]) -> Vec<u8> {
    let mut b = (list.len() as u32).to_be_bytes().to_vec();
    for (n, perm, size) in list {
        b.extend(string(n));
        b.extend(string(b"long"));
        b.extend(attrs(*perm, *size));
    }
    pkt(104, id, &b)
}

const FILE: u32 = 0o100_644;
const DIR: u32 = 0o040_755;
const LINK: u32 = 0o120_777;

type Handler = Box<dyn FnMut(u8, u32, &[u8]) -> Vec<u8> + Send>;

/// A session whose server is `h` on a thread: it answers INIT with version 3, then each request with what `h`
/// returns (framed packets, or any bytes at all). Replies wait at most 2 s.
fn fake(h: Handler) -> Session {
    fake_with(h, framed(&[2, 0, 0, 0, 3]))
}

/// `fake`, answering INIT with `version` (a VERSION packet, framed).
fn fake_with(mut h: Handler, version: Vec<u8>) -> Session {
    let (cr, sw): (PipeReader, PipeWriter) = std::io::pipe().unwrap();
    let (mut sr, cw): (PipeReader, PipeWriter) = std::io::pipe().unwrap();
    std::thread::spawn(move || {
        let mut sw = sw;
        loop {
            let mut len = [0u8; 4];
            if sr.read_exact(&mut len).is_err() {
                return;
            }
            let mut p = vec![0u8; u32::from_be_bytes(len) as usize];
            if sr.read_exact(&mut p).is_err() {
                return;
            }
            let out = if p[0] == 1 {
                version.clone()
            } else {
                h(
                    p[0],
                    u32::from_be_bytes(p[1..5].try_into().unwrap()),
                    &p[5..],
                )
            };
            if sw.write_all(&out).is_err() {
                return;
            }
        }
    });
    let t = Transport {
        reader: Box::new(cr),
        writer: Box::new(cw),
        child: None,
        stderr: Default::default(),
    };
    let mut s = Session::start(t, Duration::from_secs(5), &|| false).unwrap();
    s.timeout = Duration::from_secs(2);
    s
}

/// A server that lists one folder with `batch` and serves files from `data` by handle.
fn lister(batch: Vec<(Vec<u8>, u32, u64)>) -> Handler {
    let mut sent = false;
    Box::new(move |t, id, _| match t {
        11 => pkt(102, id, &string(b"h")),
        12 if !sent => {
            sent = true;
            let l: Vec<(&[u8], u32, u64)> =
                batch.iter().map(|(n, p, s)| (n.as_slice(), *p, *s)).collect();
            names(id, &l)
        }
        12 => status(id, FX_EOF),
        _ => status(id, FX_OK),
    })
}

#[test]
fn hostile_names_are_left_out_and_counted() {
    let hostile: Vec<(Vec<u8>, u32, u64)> = [
        &b"hello.txt"[..],
        b"sub dir",
        b".",
        b"..",
        b"new\nline.txt",
        b"trailing dot.",
        b"trailing space ",
        b"CON.txt",
        b"com1",
        b"a/b",
        b"a\\b",
        b"c:x",
        b"bad\xffname.txt",
        b"nul\0x",
        b"what?.txt",
        b"",
    ]
    .iter()
    .map(|n| (n.to_vec(), if *n == b"sub dir" { DIR } else { FILE }, 3))
    .collect();
    let mut long = vec![b'a'; 256];
    long.extend_from_slice(b".txt");
    let mut all = hostile;
    all.push((long, FILE, 1));
    all.push(("ñandú über.txt".as_bytes().to_vec(), FILE, 8));
    all.push((b"link-to-passwd".to_vec(), LINK, 11));
    let s = Mutex::new(fake(lister(all)));
    let l = list(&s, "/docs", &|| false).unwrap();
    let shown: Vec<&str> = l.entries.iter().map(|e| e.name.as_str()).collect();
    assert_eq!(
        shown,
        ["hello.txt", "sub dir", "ñandú über.txt", "link-to-passwd"]
    );
    assert_eq!(l.hidden, 13, ". and .. are not counted");
    assert!(l.entries[1].dir && !l.entries[1].link);
    assert!(l.entries[3].link && !l.entries[3].dir);
    assert!(!l.truncated);
}

#[test]
fn usable_names() {
    for ok in ["a", "a.b", "ñandú", "x y.txt", ".gitignore", "日本語.txt"] {
        assert_eq!(usable_name(ok.as_bytes()), Some(ok), "{ok}");
    }
    for bad in [
        "", ".", "..", ".. ", "a.", "a ", "CON", "con.txt", "LPT1.x", "CONIN$", "a/b", "a\\b",
        "a:b", "a\nb", "a\0b", "a<b", "a|b", "a*b", "a\"b",
    ] {
        assert_eq!(usable_name(bad.as_bytes()), None, "{bad:?}");
    }
    assert_eq!(usable_name(&[b'a'; 255]).map(str::len), Some(255));
    assert_eq!(usable_name(&[b'a'; 256]), None);
    assert_eq!(usable_name(b"\xff"), None);
}

#[test]
fn malformed_replies_parse_to_none() {
    assert_eq!(parse_reply(&[]), None);
    assert_eq!(parse_reply(&[101, 0, 0]), None, "short id");
    assert_eq!(
        parse_reply(&[102, 0, 0, 0, 1, 0, 0, 0, 9, 1]),
        None,
        "string longer than the packet"
    );
    assert_eq!(
        parse_reply(&[103, 0, 0, 0, 1, 0xFF, 0xFF, 0xFF, 0xFF]),
        None,
        "4 GiB string"
    );
    assert_eq!(
        parse_reply(&[104, 0, 0, 0, 1, 0xFF, 0xFF, 0xFF, 0xFF]),
        None,
        "4 billion names, none there"
    );
    assert_eq!(
        parse_reply(&[105, 0, 0, 0, 1, 0x80, 0, 0, 0, 0xFF, 0xFF, 0xFF, 0xFF]),
        None,
        "extended pairs that are not there"
    );
    assert_eq!(parse_reply(&[200, 0, 0, 0, 1]), None, "unknown type");
    assert_eq!(
        parse_reply(&[101, 0, 0, 0, 7, 0, 0, 0, 0]),
        Some((7, Reply::Status(0, String::new()))),
        "a status without its message"
    );
}

#[test]
fn seeded_random_replies_never_panic() {
    let mut r = crate::fuzz::Rng::new(11);
    for _ in 0..20_000 {
        let n = r.below(64);
        let mut p: Vec<u8> = (0..n).map(|_| r.step() as u8).collect();
        if let Some(t) = p.first_mut() {
            *t = [101, 102, 103, 104, 105][r.below(5)];
        }
        fuzz_check(&p);
    }
    fuzz_check(&names(1, &[(b"../../x", FILE, 1), (b"ok", FILE, 1)])[4..]);
}

#[test]
fn oversized_packet_ends_the_session() {
    let mut s = fake(Box::new(|_, _, _| {
        ((MAX_PACKET + 1) as u32).to_be_bytes().to_vec()
    }));
    let e = s.stat("/x").unwrap_err();
    assert!(s.is_dead(), "{e}");
    assert!(
        s.stat("/x").is_err(),
        "a dead session refuses every later call"
    );
}

#[test]
fn zero_length_packet_ends_the_session() {
    let mut s = fake(Box::new(|_, _, _| vec![0, 0, 0, 0]));
    assert!(s.stat("/x").is_err() && s.is_dead());
}

#[test]
fn reply_to_another_id_ends_the_session() {
    let mut s = fake(Box::new(|_, id, _| status(id + 1, FX_OK)));
    let e = s.remove("/x").unwrap_err();
    assert!(s.is_dead() && e.to_string().contains("no request"), "{e}");
}

#[test]
fn truncated_packet_then_eof_is_an_error() {
    let mut s = fake(Box::new(|_, _, _| {
        let mut v = 100u32.to_be_bytes().to_vec();
        v.extend_from_slice(&[101, 0, 0]);
        v
    }));
    // The fake keeps its pipe open: the half packet stalls, and the request times out instead of hanging.
    let t = Instant::now();
    let e = s.stat("/x").unwrap_err();
    assert_eq!(e.kind(), io::ErrorKind::TimedOut);
    assert!(t.elapsed() < Duration::from_secs(5) && s.is_dead());
}

#[test]
fn server_gone_is_an_error_not_a_hang() {
    let (cr, sw) = std::io::pipe().unwrap();
    let (mut sr, cw) = std::io::pipe().unwrap();
    std::thread::spawn(move || {
        let mut sw = sw;
        let mut b = [0u8; 9];
        let _ = sr.read_exact(&mut b);
        let _ = sw.write_all(&framed(&[2, 0, 0, 0, 3]));
        let _ = sr.read_exact(&mut [0u8; 4]); // the next request arrives, then the server ends
    });
    let t = Transport {
        reader: Box::new(cr),
        writer: Box::new(cw),
        child: None,
        stderr: Arc::new(Mutex::new(b"Connection reset by peer\r\n".to_vec())),
    };
    let mut s = Session::start(t, Duration::from_secs(5), &|| false).unwrap();
    let e = s.stat("/x").unwrap_err();
    assert_eq!(e.kind(), io::ErrorKind::ConnectionRefused, "{e}");
}

#[test]
fn login_can_be_cancelled() {
    let (cr, _sw) = std::io::pipe().unwrap();
    let (_sr, cw) = std::io::pipe().unwrap();
    let t = Transport {
        reader: Box::new(cr),
        writer: Box::new(cw),
        child: None,
        stderr: Default::default(),
    };
    let stop = AtomicBool::new(false);
    let started = Instant::now();
    std::thread::scope(|sc| {
        sc.spawn(|| {
            std::thread::sleep(Duration::from_millis(300));
            stop.store(true, Ordering::Relaxed);
        });
        let e = Session::start(t, Duration::from_secs(60), &|| stop.load(Ordering::Relaxed))
            .err()
            .unwrap();
        assert_eq!(e.kind(), io::ErrorKind::Interrupted);
    });
    assert!(started.elapsed() < Duration::from_secs(5));
}

#[test]
fn wrong_version_is_refused() {
    let (cr, sw) = std::io::pipe().unwrap();
    let (_sr, cw) = std::io::pipe().unwrap();
    let mut sw = sw;
    sw.write_all(&framed(&[2, 0, 0, 0, 6])).unwrap();
    let t = Transport {
        reader: Box::new(cr),
        writer: Box::new(cw),
        child: None,
        stderr: Default::default(),
    };
    assert!(Session::start(t, Duration::from_secs(2), &|| false).is_err());
}

#[test]
fn empty_batches_forever_are_cut_off() {
    let s = Mutex::new(fake(Box::new(|t, id, _| match t {
        11 => pkt(102, id, &string(b"h")),
        12 => names(id, &[]),
        _ => status(id, FX_OK),
    })));
    let l = list(&s, "/", &|| false).unwrap();
    assert!(l.truncated && l.entries.is_empty());
}

fn reader(data: Vec<u8>, lie: Option<usize>) -> Handler {
    Box::new(move |t, id, body| match t {
        3 => pkt(102, id, &string(b"f")),
        5 => {
            let off = u64::from_be_bytes(body[5..13].try_into().unwrap()) as usize;
            match lie {
                Some(n) => pkt(103, id, &string(&vec![7u8; n])),
                None if off >= data.len() => status(id, FX_EOF),
                None => pkt(
                    103,
                    id,
                    &string(&data[off..(off + CHUNK as usize).min(data.len())]),
                ),
            }
        }
        _ => status(id, FX_OK),
    })
}

fn get(h: Handler, max: u64) -> Result<Vec<u8>, SessionError> {
    let s = Mutex::new(fake(h));
    let mut out = Vec::new();
    let cancel = AtomicBool::new(false);
    download(
        &s,
        "/f",
        &mut out,
        max,
        &Progress {
            cancel: &cancel,
            progress: &|_| {},
        },
    )
    .map(|_| out)
}

#[test]
fn download_reads_the_whole_file() {
    let data: Vec<u8> = (0..100_000u32).map(|i| (i * 7) as u8).collect();
    assert_eq!(get(reader(data.clone(), None), u64::MAX).unwrap(), data);
}

#[test]
fn download_stops_at_its_cap() {
    let data = vec![1u8; 100_000];
    assert!(get(reader(data, None), 50_000).is_err());
}

#[test]
fn data_larger_than_asked_or_empty_is_refused() {
    assert!(get(reader(Vec::new(), Some(CHUNK as usize + 1)), u64::MAX).is_err());
    assert!(
        get(reader(Vec::new(), Some(0)), u64::MAX).is_err(),
        "an empty read forever would never end"
    );
}

#[test]
fn download_can_be_cancelled() {
    let s = Mutex::new(fake(reader(vec![0; 1 << 20], None)));
    let cancel = AtomicBool::new(false);
    let mut out = Vec::new();
    let r = download(
        &s,
        "/f",
        &mut out,
        u64::MAX,
        &Progress {
            cancel: &cancel,
            progress: &|n| {
                if n > 100_000 {
                    cancel.store(true, Ordering::Relaxed)
                }
            },
        },
    );
    assert_eq!(r.unwrap_err().kind(), io::ErrorKind::Interrupted);
    assert!(out.len() < 1 << 20);
    assert!(!locked(&s).is_dead(), "browsing goes on after a cancel");
}

#[test]
fn a_folder_inside_itself_stops_at_the_depth_cap() {
    // Every folder holds `loop`, a real folder by its attributes: a server whose folder contains itself.
    let mut opened = 0u32;
    let mut listed = std::collections::HashSet::new();
    let h: Handler = Box::new(move |t, id, body| match t {
        11 => {
            opened += 1;
            pkt(102, id, &string(&opened.to_be_bytes()))
        }
        12 if listed.insert(body.to_vec()) => names(id, &[(b"loop", DIR, 0)]),
        12 => status(id, FX_EOF),
        7 => pkt(105, id, &attrs(DIR, 0)),
        _ => status(id, FX_OK),
    });
    let s = Mutex::new(fake(h));
    let cancel = AtomicBool::new(false);
    let e = remove_tree(&s, "/x", true, &cancel, 0).unwrap_err();
    assert_eq!(e.to_string(), crate::i18n::tr("err.sftp_too_deep"));
    let dest = std::env::temp_dir().join(format!("rexplorer-sftp-loop-{}", std::process::id()));
    let e = download_tree(
        &s,
        "/x",
        &dest,
        &Progress {
            cancel: &cancel,
            progress: &|_| {},
        },
        MAX_DEPTH - 2,
        &mut 0,
    )
    .unwrap_err();
    let _ = std::fs::remove_dir_all(&dest);
    assert_eq!(e.to_string(), crate::i18n::tr("err.sftp_too_deep"));
}

#[test]
fn remove_tree_never_follows_a_link() {
    let log = Arc::new(Mutex::new(Vec::<(u8, Vec<u8>)>::new()));
    let seen = log.clone();
    let mut listed = std::collections::HashSet::new();
    let h: Handler = Box::new(move |t, id, body| {
        seen.lock().unwrap().push((t, body.to_vec()));
        match t {
            11 => pkt(102, id, body), // the handle is the folder's path
            12 if listed.insert(body.to_vec()) => {
                if &body[4..] == b"/d" {
                    names(id, &[(b"f", FILE, 1), (b"l", LINK, 1), (b"s", DIR, 0)])
                } else {
                    names(id, &[])
                }
            }
            12 => status(id, FX_EOF),
            7 => pkt(105, id, &attrs(DIR, 0)),
            _ => status(id, FX_OK),
        }
    });
    let s = Mutex::new(fake(h));
    remove_tree(&s, "/d", true, &AtomicBool::new(false), 0).unwrap();
    let ops: Vec<(u8, String)> = log
        .lock()
        .unwrap()
        .iter()
        .filter(|(t, _)| matches!(t, 13 | 15))
        .map(|(t, b)| (*t, String::from_utf8_lossy(&b[4..]).into_owned()))
        .collect();
    assert_eq!(
        ops,
        [
            (13, "/d/f".to_string()),
            (13, "/d/l".into()),
            (15, "/d/s".into()),
            (15, "/d".into())
        ]
    );
}

#[test]
fn status_codes_become_errors() {
    let mut s = fake(Box::new(|_, id, _| status(id, FX_NO_SUCH_FILE)));
    assert_eq!(
        s.stat("/nosuch").unwrap_err().kind(),
        io::ErrorKind::NotFound
    );
    let mut s = fake(Box::new(|_, id, _| status(id, FX_PERMISSION_DENIED)));
    assert_eq!(
        s.remove("/x").unwrap_err().kind(),
        io::ErrorKind::PermissionDenied
    );
    let mut s = fake(Box::new(|_, id, _| {
        let mut b = 4u32.to_be_bytes().to_vec();
        b.extend(string(b"line1\nline2\x1b[31m"));
        pkt(101, id, &b)
    }));
    let e = s.mkdir("/x").unwrap_err().to_string();
    assert!(
        !e.contains('\n') && !e.contains('\x1b'),
        "server text is escaped: {e}"
    );
    assert!(!s.is_dead(), "a refused request is not a broken session");
}

// ---- addresses ----

#[test]
fn addresses_parse_and_print() {
    let a = Address::parse("sftp://bob@example.com:2222/home/bob/my%20dir").unwrap();
    assert_eq!(
        (a.user.as_str(), a.host.as_str(), a.port, a.path.as_deref()),
        ("bob", "example.com", 2222, Some("/home/bob/my dir"))
    );
    assert_eq!(a.to_url(), "sftp://bob@example.com:2222/home/bob/my%20dir");
    let home = Address::parse("SFTP://h").unwrap();
    assert_eq!(
        (home.user.as_str(), home.port, home.path.clone()),
        ("", 22, None)
    );
    assert_eq!(home.to_url(), "sftp://h");
    assert_eq!(
        Address::parse("sftp://h/").unwrap().path.as_deref(),
        Some("/")
    );
    assert_eq!(
        Address::parse("sftp://h/a/./b/../c//").unwrap().path.as_deref(),
        Some("/a/c")
    );
    assert_eq!(
        Address::parse("sftp://h/../../etc").unwrap().path.as_deref(),
        Some("/etc")
    );
    let v6 = Address::parse("sftp://u@[::1]:2222/x").unwrap();
    assert_eq!((v6.host.as_str(), v6.port), ("::1", 2222));
    assert_eq!(v6.to_url(), "sftp://u@[::1]:2222/x");
    assert_eq!(
        Address::parse("sftp://me%40corp@h/").unwrap().user,
        "me@corp"
    );
    assert_eq!(
        Address::parse("sftp://me%40corp@h/").unwrap().to_url(),
        "sftp://me%40corp@h/"
    );
    let odd = Address::parse("sftp://h/ñandú/a%25b/c%23d").unwrap();
    assert_eq!(odd.path.as_deref(), Some("/ñandú/a%b/c#d"));
    assert_eq!(Address::parse(&odd.to_url()).unwrap(), odd, "round trip");
    assert_eq!(a.at("/").to_url(), "sftp://bob@example.com:2222/");
    assert_eq!(a.server(), "bob@example.com:2222");
}

#[test]
fn addresses_that_could_reach_ssh_as_options_are_refused() {
    use AddressError::*;
    for (text, why) in [
        ("sftp://u:pw@h/", Password),
        ("sftp://u:@h/", Password),
        ("sftp://-oProxyCommand=calc/", Host),
        ("sftp://u@-oProxyCommand=calc/", Host),
        ("sftp://-l@h/", User),
        ("sftp://%2Dl@h/", User),
        ("sftp://u%0A@h/", User),
        ("sftp://h%25x/", Host),
        ("sftp://h x/", Host),
        ("sftp://.h/", Host),
        ("sftp://h:0/", Port),
        ("sftp://h:65536/", Port),
        ("sftp://h:22x/", Port),
        ("sftp://[::1/", Host),
        ("sftp://[::1%eth0]/", Host),
        ("sftp:///x", Host),
        ("sftp://h/a%0Ab", Path),
        ("sftp://h/a%ZZ", Path),
        ("sftp://h/%FF", Path),
        ("ftp://h/", NotSftp),
    ] {
        assert_eq!(Address::parse(text), Err(why), "{text}");
    }
    // The @ of a user name like `a@b` reaches ssh only through -l, as one word.
    assert_eq!(Address::parse("sftp://a%40b@h/").unwrap().user, "a@b");
    assert_eq!(
        Address::parse("sftp://a@b@h:22/").unwrap().user,
        "a@b",
        "the last @ ends the user, as in connect::redact"
    );
}

#[test]
fn paths_join_and_climb() {
    assert_eq!(join("/", "a"), "/a");
    assert_eq!(join("/a", "b"), "/a/b");
    assert_eq!(parent("/a/b").as_deref(), Some("/a"));
    assert_eq!(parent("/a").as_deref(), Some("/"));
    assert_eq!(parent("/"), None);
}

#[test]
fn ssh_arguments_keep_the_host_after_the_double_dash() {
    let own = Path::new(r"C:\Users\A B\AppData\Roaming\100%\rexplorer\known_hosts");
    let a = Address::parse("sftp://bob@example.com:2222/x").unwrap();
    let args = ssh_args(&a, own);
    let dash = args.iter().position(|x| x == "--").unwrap();
    assert_eq!(&args[dash + 1..], ["example.com", "sftp"]);
    assert_eq!(&args[..5], ["-s", "-l", "bob", "-p", "2222"]);
    assert!(args.iter().any(|i| i == "StrictHostKeyChecking=ask"));
    assert!(args.iter().any(|x| x == r#"UserKnownHostsFile="C:/Users/A B/AppData/Roaming/100%%/rexplorer/known_hosts" ~/.ssh/known_hosts"#), "{args:?}");
    // AppData redirected to a share: ssh's word splitting would read `\\srv` as `\srv`, a folder on the current drive.
    assert_eq!(
        ssh_file(Path::new(
            r"\\srv\home\u\AppData\Roaming\rexplorer\known_hosts"
        )),
        r#""//srv/home/u/AppData/Roaming/rexplorer/known_hosts""#
    );
    for weak in [
        "StrictHostKeyChecking=no",
        "accept-new",
        "ProxyCommand",
        "LocalCommand",
        "PermitLocalCommand",
    ] {
        assert!(!args.iter().any(|x| x.contains(weak)), "{weak}");
    }
    // The vector reaches ssh as these exact words (crash::quote_arg, as the command line rexplorer builds).
    let mut n = 0;
    let line = crate::crash::command_line(&ssh_path(), &args);
    let argv = unsafe {
        windows::Win32::UI::Shell::CommandLineToArgvW(windows::core::PCWSTR(line.as_ptr()), &mut n)
    };
    let got: Vec<String> = (0..n as usize)
        .map(|i| unsafe { (*argv.add(i)).to_string().unwrap() })
        .collect();
    unsafe {
        windows::Win32::Foundation::LocalFree(Some(windows::Win32::Foundation::HLOCAL(argv as _)))
    };
    assert_eq!(&got[1..], &args[..]);
    // No user: no -l at all (ssh's own default).
    assert_eq!(
        &ssh_args(&Address::parse("sftp://h").unwrap(), own)[..3],
        ["-s", "-p", "22"]
    );
    let cmd = ssh_command(&a, own, Path::new(r"C:\x\rexplorer.exe"), 42);
    assert!(
        cmd.get_program().to_string_lossy().ends_with(r"\System32\OpenSSH\ssh.exe")
            || cmd
                .get_program()
                .to_string_lossy()
                .to_lowercase()
                .ends_with(r"\system32\openssh\ssh.exe")
    );
    let env: Vec<(String, String)> = cmd
        .get_envs()
        .filter_map(|(k, v)| {
            Some((
                k.to_string_lossy().into_owned(),
                v?.to_string_lossy().into_owned(),
            ))
        })
        .collect();
    assert!(
        env.contains(&(ASKPASS_ENV.into(), "1".into()))
            && env.contains(&("SSH_ASKPASS_REQUIRE".into(), "force".into()))
    );
    assert!(
        !env.iter().any(|(_, v)| v.contains("pw")),
        "no secret in the environment"
    );
}

// ---- askpass ----

#[test]
fn prompts_are_told_apart() {
    let q = "The authenticity of host '[127.0.0.1]:2222 ([127.0.0.1]:2222)' can't be established.\nED25519 key fingerprint is SHA256:KGqFYhXquVZi0e6D8SnL7QwTWhZ5yGD3Z7KBW6z+ur8.\nThis key is not known by any other names.\nAre you sure you want to continue connecting (yes/no/[fingerprint])? ";
    assert_eq!(
        classify(q),
        Prompt::HostKey {
            host: "[127.0.0.1]:2222".into(),
            kind: "ED25519".into(),
            fingerprint: "SHA256:KGqFYhXquVZi0e6D8SnL7QwTWhZ5yGD3Z7KBW6z+ur8".into(),
            other_known: false
        }
    );
    assert_eq!(
        classify("spike@127.0.0.1's password: "),
        Prompt::Password("spike@127.0.0.1".into())
    );
    assert_eq!(
        classify("Enter passphrase for key 'C:\\Users\\a/.ssh/id_ed25519': "),
        Prompt::Passphrase("C:\\Users\\a/.ssh/id_ed25519".into())
    );
    assert!(matches!(
        classify(
            "Warning: the ECDSA host key differs\nAre you sure you want to continue connecting (yes/no)? "
        ),
        Prompt::Question(_)
    ));
    let server = classify("Verification code:\x1b[2J\n\rtrick");
    assert!(
        matches!(&server, Prompt::Other(t) if !t.contains('\x1b') && !t.contains('\n')),
        "{server:?}"
    );
    // A fingerprint line that is not SHA-256 is not the known question.
    assert!(matches!(
        classify(
            "The authenticity of host 'h' can't be established.\nRSA key fingerprint is MD5:aa.\nAre you sure you want to continue connecting (yes/no)? "
        ),
        Prompt::Question(_)
    ));
}

#[test]
fn ssh_failures_say_why() {
    let changed = "@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@\r\n@    WARNING: REMOTE HOST IDENTIFICATION HAS CHANGED!     @\r\nOffending ED25519 key in C:\\Users\\x\\AppData\\Roaming\\rexplorer\\known_hosts:1\r\nHost key for [127.0.0.1]:2222 has changed and you have requested strict checking.\r\nHost key verification failed.\r\n";
    let e = ssh_failure(changed);
    assert_eq!(e.kind(), io::ErrorKind::PermissionDenied);
    assert!(e.to_string().contains(r"rexplorer\known_hosts:1"), "{e}");
    assert_eq!(
        e.to_string(),
        crate::i18n::trf(
            "err.sftp_key_changed",
            &[(
                "place",
                &r"C:\Users\x\AppData\Roaming\rexplorer\known_hosts:1"
            )]
        )
    );
    let ours = ssh_failure(
        "WARNING: REMOTE HOST IDENTIFICATION HAS CHANGED!\r\nOffending ED25519 key in C:/Users/x/AppData/Roaming/rexplorer/known_hosts:2\r\n",
    );
    assert!(
        ours.to_string().contains(r"C:\Users\x\AppData\Roaming\rexplorer\known_hosts:2"),
        "{ours}"
    );
    assert_eq!(
        ssh_failure("Host key verification failed.\r\n").to_string(),
        crate::i18n::tr("err.sftp_host_untrusted")
    );
    assert_eq!(
        ssh_failure("u@h: Permission denied (publickey,password).\r\n").to_string(),
        crate::i18n::tr("err.sftp_login")
    );
    // A wrong key passphrase: ssh says only this (seen with a passphrase key against the test server).
    assert!(crate::i18n::tr("err.sftp_login").contains("passphrase"));
    assert_eq!(
        ssh_failure("ssh: Could not resolve hostname nosuch: No such host is known.\r\n")
            .to_string(),
        crate::i18n::tr("err.sftp_resolve")
    );
    assert_eq!(
        ssh_failure("ssh: connect to host h port 22: Connection refused\r\n").to_string(),
        crate::i18n::tr("err.sftp_unreachable")
    );
    let other = ssh_failure("banner\x1b[31m from the server\r\n").to_string();
    assert!(!other.contains('\x1b'), "{other}");
}

// ---- a real server half: Git for Windows' sftp-server.exe on a temp folder (no SSH layer) ----

#[test]
fn against_git_sftp_server() {
    let exe = Path::new(r"C:\Program Files\Git\usr\lib\ssh\sftp-server.exe");
    if !exe.is_file() {
        println!(
            "SKIP against_git_sftp_server: {} is not here (Git for Windows not installed)",
            exe.display()
        );
        return;
    }
    let dir = std::env::temp_dir().join(format!("rexplorer-sftp-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("sub dir")).unwrap();
    let big: Vec<u8> = (0..300_000u32).map(|i| (i.wrapping_mul(2654435761) >> 24) as u8).collect();
    std::fs::write(dir.join("big.bin"), &big).unwrap();
    std::fs::write(dir.join("ñandú.txt"), "x").unwrap();
    let mut cmd = Command::new(exe);
    // Its msys DLLs are in Git's usr\bin, on PATH in Git Bash only: else it cannot start from PowerShell or cmd.
    let path = format!(
        r"C:\Program Files\Git\usr\bin;{}",
        std::env::var("PATH").unwrap_or_default()
    );
    cmd.current_dir(&dir).env("PATH", path);
    let s = Mutex::new(
        Session::start(
            Transport::spawn(&mut cmd).unwrap(),
            Duration::from_secs(10),
            &|| false,
        )
        .unwrap(),
    );
    let home = locked(&s).realpath(".").unwrap();
    assert!(home.starts_with('/'), "{home}");
    let mut l = list(&s, &home, &|| false).unwrap().entries;
    l.sort_by(|a, b| a.name.cmp(&b.name));
    let names: Vec<(&str, bool)> = l.iter().map(|e| (e.name.as_str(), e.dir)).collect();
    assert_eq!(
        names,
        [("big.bin", false), ("sub dir", true), ("ñandú.txt", false)]
    );
    assert_eq!(l[0].size, big.len() as u64);
    let (cancel, p) = (AtomicBool::new(false), |_: u64| {});
    let prog = Progress {
        cancel: &cancel,
        progress: &p,
    };
    let mut got = Vec::new();
    download(&s, &join(&home, "big.bin"), &mut got, u64::MAX, &prog).unwrap();
    assert!(got == big);
    let up = join(&home, "sub dir/up.bin");
    upload(&s, &mut &big[..100_001], &up, &prog).unwrap();
    assert_eq!(
        std::fs::read(dir.join("sub dir").join("up.bin")).unwrap(),
        &big[..100_001]
    );
    locked(&s).rename(&up, &join(&home, "sub dir/renamed.bin")).unwrap();
    assert!(dir.join("sub dir").join("renamed.bin").is_file());
    // Replace over an existing file: OpenSSH's server offers posix-rename, so it is one step and nothing is left beside.
    assert!(locked(&s).posix_rename, "the VERSION extensions were read");
    put_file(
        &s,
        &mut &b"replaced"[..],
        &join(&home, "sub dir"),
        "renamed.bin",
        true,
        &prog,
    )
    .unwrap();
    assert_eq!(
        std::fs::read(dir.join("sub dir").join("renamed.bin")).unwrap(),
        b"replaced"
    );
    assert_eq!(
        std::fs::read_dir(dir.join("sub dir")).unwrap().count(),
        1,
        "no .part or .old file left"
    );
    upload(
        &s,
        &mut &big[..100_001],
        &join(&home, "sub dir/renamed.bin"),
        &prog,
    )
    .unwrap();
    locked(&s).mkdir(&join(&home, "new")).unwrap();
    assert!(dir.join("new").is_dir());
    let tree = dir.join("out");
    download_tree(&s, &join(&home, "sub dir"), &tree, &prog, 0, &mut 0).unwrap();
    assert_eq!(
        std::fs::read(tree.join("renamed.bin")).unwrap(),
        &big[..100_001]
    );
    remove_tree(&s, &join(&home, "sub dir"), true, &cancel, 0).unwrap();
    assert!(!dir.join("sub dir").exists());
    locked(&s).rmdir(&join(&home, "new")).unwrap();
    assert_eq!(
        locked(&s).stat(&join(&home, "nosuch")).unwrap_err().kind(),
        io::ErrorKind::NotFound
    );
    let pid = locked(&s).pid();
    drop(s);
    let _ = std::fs::remove_dir_all(&dir);
    // The server half is reaped with the session.
    let left = Command::new("tasklist")
        .args(["/FI", &format!("PID eq {}", pid.unwrap())])
        .output()
        .unwrap();
    assert!(!String::from_utf8_lossy(&left.stdout).contains("sftp-server"));
}

// ---- review-u11 fixes ----

/// A server that sends VERSION, then 200 KB status packets nobody asked for, and counts the bytes taken from it.
struct Flood {
    first: bool,
    read: Arc<std::sync::atomic::AtomicUsize>,
    buf: Vec<u8>,
    pos: usize,
}

impl Read for Flood {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if self.read.load(Ordering::Relaxed) >= 64 << 20 {
            return Ok(0);
        }
        if self.pos == self.buf.len() {
            self.buf = if std::mem::take(&mut self.first) {
                framed(&[2, 0, 0, 0, 3])
            } else {
                let mut b = vec![101u8, 0, 0, 0, 99, 0, 0, 0, 4];
                b.extend(string(&vec![b'x'; 200_000]));
                framed(&b)
            };
            self.pos = 0;
        }
        let n = out.len().min(self.buf.len() - self.pos);
        out[..n].copy_from_slice(&self.buf[self.pos..self.pos + n]);
        self.pos += n;
        self.read.fetch_add(n, Ordering::Relaxed);
        Ok(n)
    }
}

/// U11-02: before, the reader queued 64 MiB nobody asked for and the session still looked healthy.
#[test]
fn a_server_sending_unasked_packets_is_cut_off() {
    let read = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let flood = Flood {
        first: true,
        read: read.clone(),
        buf: Vec::new(),
        pos: 0,
    };
    let t = Transport {
        reader: Box::new(flood),
        writer: Box::new(io::sink()),
        child: None,
        stderr: Default::default(),
    };
    let mut s = Session::start(t, Duration::from_secs(5), &|| false).unwrap();
    std::thread::sleep(Duration::from_millis(1500));
    let n = read.load(Ordering::Relaxed);
    assert!(n < 4 * MAX_PACKET, "read {n} bytes nobody asked for");
    assert!(s.is_dead(), "the session ends: the next load logs in again");
    assert!(s.stat("/x").is_err());
}

/// U11-03: before, a write the server never read blocked past the timeout with no way out.
#[test]
fn a_write_the_server_never_reads_ends_at_the_timeout() {
    let (cr, mut sw): (PipeReader, PipeWriter) = std::io::pipe().unwrap();
    let (sr, cw): (PipeReader, PipeWriter) = std::io::pipe().unwrap();
    sw.write_all(&framed(&[2, 0, 0, 0, 3])).unwrap();
    let t = Transport {
        reader: Box::new(cr),
        writer: Box::new(cw),
        child: None,
        stderr: Default::default(),
    };
    let mut s = Session::start(t, Duration::from_secs(5), &|| false).unwrap();
    s.timeout = Duration::from_secs(1);
    let started = Instant::now();
    let e = s.write(b"h", 0, &vec![0u8; 1 << 20]).unwrap_err();
    assert_eq!(e.kind(), io::ErrorKind::TimedOut, "{e}");
    assert!(started.elapsed() < Duration::from_secs(3) && s.is_dead());
    drop((sr, sw)); // the writer thread ends once the pipe breaks
}

/// U11-03: the window closing sets the abort flag, which ends a blocked write from another thread at once.
#[test]
fn the_abort_flag_ends_a_blocked_write_from_another_thread() {
    let (cr, mut sw): (PipeReader, PipeWriter) = std::io::pipe().unwrap();
    let (sr, cw): (PipeReader, PipeWriter) = std::io::pipe().unwrap();
    sw.write_all(&framed(&[2, 0, 0, 0, 3])).unwrap();
    let t = Transport {
        reader: Box::new(cr),
        writer: Box::new(cw),
        child: None,
        stderr: Default::default(),
    };
    let s = Mutex::new(Session::start(t, Duration::from_secs(5), &|| false).unwrap());
    let abort = locked(&s).abort_flag();
    let started = Instant::now();
    std::thread::scope(|sc| {
        sc.spawn(|| {
            std::thread::sleep(Duration::from_millis(300));
            abort.store(true, Ordering::SeqCst);
        });
        let e = locked(&s).write(b"h", 0, &vec![0u8; 1 << 20]).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::Interrupted, "{e}");
    });
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "{:?}",
        started.elapsed()
    );
    drop((sr, sw));
}

#[test]
fn an_aborted_session_never_starts_another_fast_request() {
    let requests = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let seen = requests.clone();
    let mut s = fake(Box::new(move |_, id, _| {
        seen.fetch_add(1, Ordering::SeqCst);
        status(id, FX_OK)
    }));
    s.abort_flag().store(true, Ordering::SeqCst);
    let e = s.mkdir("/must-not-exist").unwrap_err();
    assert_eq!(e.kind(), io::ErrorKind::Interrupted);
    assert!(s.is_dead());
    assert_eq!(requests.load(Ordering::SeqCst), 0);
}

/// U11-15: rexplorer's own allow-list, not ssh's check, keeps shell and option characters out of `-l`.
#[test]
fn user_names_and_hosts_pass_an_allow_list() {
    for user in ["bob", "a.b", "a-b", "a_b", "me@corp.example", r"CORP\me", "josé", "ñandú", "A1"]
    {
        let enc = user.replace('\\', "%5C").replace('@', "%40");
        assert_eq!(
            Address::parse(&format!("sftp://{enc}@h/")).map(|a| a.user),
            Ok(user.to_string()),
            "{user}"
        );
    }
    for user in [
        "a%26calc", "x%24(id)", "a%7Cb", "a%3Bb", "a%60b%60", "a%20b", "a%20-oX", "a%5C", "-l",
        "%2Dl", "a'b", "a%22b", "a%3Cb", "a%3Eb", "a(b", "a%7Bb", "a%0Ab", "a%09b", "a%25b", "a*b",
        "a!b", "a~b",
    ] {
        assert_eq!(
            Address::parse(&format!("sftp://{user}@h/")),
            Err(AddressError::User),
            "{user}"
        );
    }
    for host in ["h;x", "h&x", "h$x", "h(x", "h%60x", "-h", "h%20x", "h'x", "h|x"] {
        assert_eq!(
            Address::parse(&format!("sftp://{host}/")),
            Err(AddressError::Host),
            "{host}"
        );
    }
    // A path may hold any name a server allows (`R&D (2024)`): it goes only into SFTP packets, never to ssh.
    let a = Address::parse("sftp://u@h/R%26D%20(2024)%3B%60x%60").unwrap();
    assert_eq!(a.path.as_deref(), Some("/R&D (2024);`x`"));
    assert!(!ssh_args(&a, Path::new(r"C:\kh")).iter().any(|x| x.contains("R&D")));
}

/// U11-01: before, this prompt was shown as a first connection ("rexplorer has not connected to … before").
#[test]
fn a_key_of_another_type_already_known_is_flagged() {
    let p = "The authenticity of host 'srv.example (203.0.113.5)' can't be established\nbut keys of different type are already known for this host.\nRSA key fingerprint is SHA256:AAAABBBBCCCCDDDDEEEEFFFFGGGGHHHHIIIIJJJJKKK.\nThis key is not known by any other names.\nAre you sure you want to continue connecting (yes/no/[fingerprint])? ";
    assert_eq!(
        classify(p),
        Prompt::HostKey {
            host: "srv.example".into(),
            kind: "RSA".into(),
            fingerprint: "SHA256:AAAABBBBCCCCDDDDEEEEFFFFGGGGHHHHIIIIJJJJKKK".into(),
            other_known: true
        }
    );
    let text = crate::i18n::trf(
        "dlg.sftp_hostkey_other",
        &[("host", &"srv.example"), ("kind", &"RSA"), ("fingerprint", &"SHA256:AAAA")],
    );
    assert!(
        text.contains("SHA256:AAAA")
            && text.contains("intercepting")
            && !text.contains("has not connected"),
        "{text}"
    );
}

/// A server holding files in memory, path to bytes, that carries out OPEN, WRITE, CLOSE, REMOVE, RENAME (refused onto
/// an existing name, as version 3 says) and posix-rename, each unless `refuse(op, from, to)`; what it did is logged.
type Files = Arc<Mutex<std::collections::BTreeMap<String, Vec<u8>>>>;

fn mem(
    files: &Files,
    log: &Arc<Mutex<Vec<String>>>,
    refuse: impl Fn(&str, &str, &str) -> bool + Send + 'static,
) -> Handler {
    let (files, log) = (files.clone(), log.clone());
    Box::new(move |t, id, body| {
        let mut b = Buf(body);
        let text = |b: &mut Buf| String::from_utf8(b.string().unwrap().to_vec()).unwrap();
        let mut f = files.lock().unwrap();
        let done = |what: String| log.lock().unwrap().push(what);
        match t {
            3 => {
                let path = text(&mut b);
                let flags = b.u32().unwrap();
                if flags & 0x20 != 0 && f.contains_key(&path) {
                    return status(id, 4);
                }
                if flags & 0x08 != 0 {
                    f.insert(path.clone(), Vec::new());
                }
                pkt(102, id, &string(path.as_bytes()))
            }
            6 => {
                let (path, off) = (text(&mut b), b.u64().unwrap() as usize);
                let data = b.string().unwrap();
                let v = f.get_mut(&path).unwrap();
                v.resize(off, 0);
                v.extend_from_slice(data);
                status(id, FX_OK)
            }
            13 => {
                let path = text(&mut b);
                if refuse("remove", &path, "") {
                    return status(id, FX_PERMISSION_DENIED);
                }
                done(format!("remove {path}"));
                status(
                    id,
                    if f.remove(&path).is_some() {
                        FX_OK
                    } else {
                        FX_NO_SUCH_FILE
                    },
                )
            }
            18 | 200 => {
                let op = if t == 200 && text(&mut b) == "posix-rename@openssh.com" {
                    "posix"
                } else {
                    "rename"
                };
                let (from, to) = (text(&mut b), text(&mut b));
                if !f.contains_key(&from) {
                    return status(id, FX_NO_SUCH_FILE);
                }
                if refuse(op, &from, &to) || op == "rename" && f.contains_key(&to) {
                    // A refused posix-rename is answered as a server that does not support it would.
                    return status(
                        id,
                        if op == "posix" {
                            FX_OP_UNSUPPORTED
                        } else {
                            FX_PERMISSION_DENIED
                        },
                    );
                }
                done(format!("{op} {from} {to}"));
                let v = f.remove(&from).unwrap();
                f.insert(to, v);
                status(id, FX_OK)
            }
            _ => status(id, FX_OK),
        }
    })
}

/// Pastes "new" over `/d/report.txt` ("old") on a `mem` server; the files after it, and what it said.
#[allow(clippy::type_complexity)] // a test helper's one-off tuple: files, log, result
fn replace_on(
    posix: bool,
    refuse: impl Fn(&str, &str, &str) -> bool + Send + 'static,
) -> (
    Vec<(String, String)>,
    Vec<String>,
    Result<u64, SessionError>,
) {
    let files: Files = Arc::new(Mutex::new(
        [("/d/report.txt".to_string(), b"old".to_vec())].into(),
    ));
    let log = Arc::new(Mutex::new(Vec::new()));
    let mut version = vec![2, 0, 0, 0, 3];
    if posix {
        version.extend(string(b"posix-rename@openssh.com"));
        version.extend(string(b"1"));
    }
    let s = Mutex::new(fake_with(mem(&files, &log, refuse), framed(&version)));
    let cancel = AtomicBool::new(false);
    let r = put_file(
        &s,
        &mut &b"new"[..],
        "/d",
        "report.txt",
        true,
        &Progress {
            cancel: &cancel,
            progress: &|_| {},
        },
    );
    let after = files
        .lock()
        .unwrap()
        .iter()
        .map(|(k, v)| (k.clone(), String::from_utf8_lossy(v).into_owned()))
        .collect();
    let log = log.lock().unwrap().clone();
    (after, log, r)
}

fn pair(k: &str, v: &str) -> (String, String) {
    (k.to_string(), v.to_string())
}

/// U11-04: a server that offers posix-rename replaces in one step; the plain RENAME is never needed.
#[test]
fn replace_takes_the_name_in_one_step_with_posix_rename() {
    let (after, log, r) = replace_on(true, |op, _, _| op == "rename");
    assert_eq!(r.unwrap(), 3);
    assert_eq!(after, [pair("/d/report.txt", "new")]);
    assert_eq!(
        log,
        [format!(
            "posix /d/.report.txt.part-{} /d/report.txt",
            std::process::id()
        )]
    );
}

/// U11-04: with RENAME only, the old file goes aside, the new one takes the name, then the old one is removed.
#[test]
fn replace_moves_the_old_file_aside_then_removes_it() {
    let pid = std::process::id();
    let (after, log, r) = replace_on(false, |_, _, _| false);
    assert_eq!(r.unwrap(), 3);
    assert_eq!(after, [pair("/d/report.txt", "new")]);
    assert_eq!(
        log[2],
        format!("remove /d/.report.txt.old-{pid}"),
        "{log:?}"
    );
}

/// U11-04: before, the original was removed first, then the refused rename removed the upload too.
#[test]
fn replace_refused_at_the_first_rename_leaves_the_original() {
    let (after, log, r) = replace_on(false, |op, _, _| op == "rename");
    assert_eq!(r.unwrap_err().kind(), io::ErrorKind::PermissionDenied);
    assert_eq!(
        after,
        [pair("/d/report.txt", "old")],
        "the original is untouched; the upload is removed"
    );
    assert!(!log.iter().any(|l| l == "remove /d/report.txt"), "{log:?}");
}

#[test]
fn replace_puts_the_original_back_when_the_new_copy_cannot_take_its_name() {
    let (after, _, r) = replace_on(false, |op, from, _| {
        op == "rename" && from.contains(".part-")
    });
    assert_eq!(r.unwrap_err().kind(), io::ErrorKind::PermissionDenied);
    assert_eq!(after, [pair("/d/report.txt", "old")]);
}

#[test]
fn replace_keeps_both_copies_and_names_them_when_the_original_cannot_go_back() {
    let pid = std::process::id();
    let (after, log, r) = replace_on(false, |op, from, _| {
        op == "rename" && from != "/d/report.txt"
    });
    let (old, new) = (
        format!(".report.txt.old-{pid}"),
        format!(".report.txt.part-{pid}"),
    );
    assert_eq!(
        after,
        [pair(&format!("/d/{old}"), "old"), pair(&format!("/d/{new}"), "new")],
        "nothing is removed: {log:?}"
    );
    let e = r.unwrap_err().to_string();
    assert_eq!(
        e,
        crate::i18n::trf(
            "err.sftp_replace_kept",
            &[("name", &"report.txt"), ("old", &old), ("new", &new)]
        )
    );
}

#[test]
fn replace_whose_old_copy_cannot_be_removed_leaves_it_aside() {
    let pid = std::process::id();
    let (after, _, r) = replace_on(false, |op, _, _| op == "remove");
    assert!(r.is_ok());
    assert_eq!(
        after,
        [pair(&format!("/d/.report.txt.old-{pid}"), "old"), pair("/d/report.txt", "new")]
    );
}

/// A file removed on the server since the listing: Replace still uploads it (before the aside step, this worked too).
#[test]
fn replace_of_a_file_gone_since_the_listing_uploads_it() {
    let files: Files = Default::default();
    let log = Arc::new(Mutex::new(Vec::new()));
    let s = Mutex::new(fake(mem(&files, &log, |_, _, _| false)));
    let cancel = AtomicBool::new(false);
    put_file(
        &s,
        &mut &b"new"[..],
        "/d",
        "report.txt",
        true,
        &Progress {
            cancel: &cancel,
            progress: &|_| {},
        },
    )
    .unwrap();
    assert_eq!(
        files.lock().unwrap().get("/d/report.txt").map(Vec::as_slice),
        Some(&b"new"[..])
    );
}

#[test]
fn a_new_file_takes_its_name_through_its_part_file() {
    let files: Files = Default::default();
    let log = Arc::new(Mutex::new(Vec::new()));
    let s = Mutex::new(fake(mem(&files, &log, |_, _, _| false)));
    let cancel = AtomicBool::new(false);
    put_file(
        &s,
        &mut &b"abc"[..],
        "/d",
        "n.txt",
        false,
        &Progress {
            cancel: &cancel,
            progress: &|_| {},
        },
    )
    .unwrap();
    assert_eq!(
        files
            .lock()
            .unwrap()
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect::<Vec<_>>(),
        [("/d/n.txt".to_string(), b"abc".to_vec())]
    );
}

/// U11-05 and U11-16: a folder copy marks every file as from the Internet, and of two names that differ only in case
/// (one file on Windows) the second is left out and counted, not written over the first.
#[test]
fn a_folder_copy_marks_each_file_and_leaves_out_case_twins() {
    let h: Handler = Box::new(move |t, id, body| match t {
        11 => pkt(102, id, body),
        12 if &body[4..] == b"/x" => names(
            id,
            &[
                (b"README", FILE, 3),
                (b"readme", FILE, 3),
                (b"bad\x01", FILE, 3),
                (b"sub", DIR, 0),
            ],
        ),
        12 if &body[4..] == b"/x/sub" => names(id, &[(b"a.txt", FILE, 3)]),
        12 => status(id, FX_EOF),
        3 => pkt(102, id, &[0, 0, 0, 1, b'f']),
        5 if body[5..13] == [0; 8] => pkt(103, id, &string(b"abc")),
        5 => status(id, FX_EOF),
        _ => status(id, FX_OK),
    });
    // Each folder lists once, then says EOF.
    let mut listed = std::collections::HashSet::new();
    let mut h = h;
    let h: Handler = Box::new(move |t, id, body| {
        if t == 12 && !listed.insert(body.to_vec()) {
            status(id, FX_EOF)
        } else {
            h(t, id, body)
        }
    });
    let s = Mutex::new(fake(h));
    let dest = std::env::temp_dir().join(format!("rexplorer-sftp-tree-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dest);
    let cancel = AtomicBool::new(false);
    let mut left_out = 0;
    let n = download_tree(
        &s,
        "/x",
        &dest,
        &Progress {
            cancel: &cancel,
            progress: &|_| {},
        },
        0,
        &mut left_out,
    )
    .unwrap();
    let zone = |p: &Path| {
        std::fs::read_to_string(format!("{}:Zone.Identifier", p.display())).unwrap_or_default()
    };
    let (readme, a) = (dest.join("README"), dest.join("sub").join("a.txt"));
    let got = (
        n,
        left_out,
        std::fs::read(&readme).ok(),
        zone(&readme),
        zone(&a),
    );
    let _ = std::fs::remove_dir_all(&dest);
    assert_eq!(got.0, 6);
    assert_eq!(
        got.1, 2,
        "readme (a case twin) and a name Windows cannot use"
    );
    assert_eq!(got.2.as_deref(), Some(&b"abc"[..]));
    assert!(
        got.3.contains("ZoneId=3") && got.4.contains("ZoneId=3"),
        "{got:?}"
    );
}

/// U11-12: a server whose listing gives a link's target attributes (a folder) does not make Delete go into it.
#[test]
fn remove_tree_checks_a_folder_with_lstat_before_going_in() {
    let log = Arc::new(Mutex::new(Vec::<(u8, String)>::new()));
    let seen = log.clone();
    let h: Handler = Box::new(move |t, id, body| {
        seen.lock().unwrap().push((t, String::from_utf8_lossy(&body[4..]).into_owned()));
        match t {
            7 => pkt(105, id, &attrs(LINK, 0)),
            _ => status(id, FX_OK),
        }
    });
    let s = Mutex::new(fake(h));
    remove_tree(&s, "/d/l", true, &AtomicBool::new(false), 0).unwrap();
    assert_eq!(
        *log.lock().unwrap(),
        [(7, "/d/l".to_string()), (13, "/d/l".to_string())],
        "no OPENDIR of the link's target"
    );
}

/// U11-09: a listing stops between batches once nobody waits for it.
#[test]
fn a_listing_stops_between_batches() {
    let s = Mutex::new(fake(Box::new(|t, id, _| match t {
        11 => pkt(102, id, &string(b"h")),
        12 => names(id, &[(b"a", FILE, 1)]),
        _ => status(id, FX_OK),
    })));
    let batches = std::cell::Cell::new(0);
    let e = list(&s, "/", &|| {
        batches.set(batches.get() + 1);
        batches.get() > 2
    })
    .unwrap_err();
    assert_eq!(e.kind(), io::ErrorKind::Interrupted);
    assert_eq!(batches.get(), 3);
    assert!(!locked(&s).is_dead());
}

// ---- the job ssh runs in ----

/// Processes whose parent is `parent`, with their names.
fn children_of(parent: u32) -> Vec<(u32, String)> {
    use windows::Win32::System::Diagnostics::ToolHelp::*;
    let mut out = Vec::new();
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0).unwrap();
        let mut e = PROCESSENTRY32W {
            dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        let mut more = Process32FirstW(snap, &mut e).is_ok();
        while more {
            if e.th32ParentProcessID == parent {
                let n = e.szExeFile.iter().position(|&c| c == 0).unwrap_or(e.szExeFile.len());
                out.push((
                    e.th32ProcessID,
                    String::from_utf16_lossy(&e.szExeFile[..n]).to_lowercase(),
                ));
            }
            more = Process32NextW(snap, &mut e).is_ok();
        }
        let _ = windows::Win32::Foundation::CloseHandle(snap);
    }
    out
}

/// A handle that holds process `pid` itself (a pid Windows reuses is another process), and its creation time.
fn hold(pid: u32) -> (windows::Win32::Foundation::HANDLE, u64) {
    use windows::Win32::Foundation::FILETIME;
    use windows::Win32::System::Threading::*;
    unsafe {
        let h = OpenProcess(
            PROCESS_SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION,
            false,
            pid,
        )
        .unwrap();
        let (mut c, mut x, mut k, mut u) = (
            FILETIME::default(),
            FILETIME::default(),
            FILETIME::default(),
            FILETIME::default(),
        );
        GetProcessTimes(h, &mut c, &mut x, &mut k, &mut u).unwrap();
        (h, (c.dwHighDateTime as u64) << 32 | c.dwLowDateTime as u64)
    }
}

fn ends_within(h: windows::Win32::Foundation::HANDLE, ms: u32) -> bool {
    use windows::Win32::Foundation::WAIT_OBJECT_0;
    unsafe {
        let ended = windows::Win32::System::Threading::WaitForSingleObject(h, ms) == WAIT_OBJECT_0;
        let _ = windows::Win32::Foundation::CloseHandle(h);
        ended
    }
}

/// A child of `parent` named `exe`, waited for up to 5 s.
fn child_named(parent: u32, exe: &str) -> u32 {
    let until = Instant::now() + Duration::from_secs(5);
    loop {
        if let Some((pid, _)) = children_of(parent).into_iter().find(|(_, n)| n == exe) {
            return pid;
        }
        assert!(Instant::now() < until, "no {exe} under {parent}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// U11-08: before, ending a session killed ssh only, and what it had started (the askpass prompt, a ProxyCommand)
/// stayed. Here cmd stands for ssh and the ping it starts for the askpass prompt.
#[test]
fn ending_a_session_ends_what_its_process_started() {
    let mut t =
        Transport::spawn(Command::new("cmd.exe").args(["/d", "/c", "ping -n 30 127.0.0.1 >nul"]))
            .unwrap();
    let child = t.child.as_mut().unwrap();
    let (ping, _) = hold(child_named(child.pid(), "ping.exe"));
    child.kill();
    assert!(
        ends_within(ping, 5000),
        "the grandchild outlived the session"
    );
}

/// A job that cannot be used: the child is ended and the start is an error, never a process outside the job.
#[test]
fn a_child_that_cannot_join_its_job_is_ended() {
    let before: Vec<u32> = children_of(std::process::id())
        .into_iter()
        .filter(|(_, n)| n == "ping.exe")
        .map(|(p, _)| p)
        .collect();
    let e = start_in_job(
        Command::new("ping.exe").args(["-n", "30", "127.0.0.1"]),
        &Job(0),
    )
    .unwrap_err();
    assert!(
        e.to_string().starts_with(
            crate::i18n::trf("err.sftp_job", &[("error", &"")]).trim_end_matches(").")
        ),
        "{e}"
    );
    let left: Vec<u32> = children_of(std::process::id())
        .into_iter()
        .filter(|(p, n)| n == "ping.exe" && !before.contains(p))
        .map(|(p, _)| p)
        .collect();
    assert!(left.is_empty(), "{left:?}");
}

/// Part C: killed as a crash would, the process that owns the session takes its child with it: 20 runs, each child
/// held by a handle (so the same process, not just a pid) and ended within 5 s. The test runs itself as the owner.
#[test]
fn killing_the_owner_ends_its_child_every_time() {
    const ROLE: &str = "REXPLORER_TEST_JOB_OWNER";
    if std::env::var_os(ROLE).is_some() {
        let t =
            Transport::spawn(Command::new("ping.exe").args(["-n", "120", "127.0.0.1"])).unwrap();
        println!("PID {}", t.child.as_ref().unwrap().pid());
        loop {
            std::thread::sleep(Duration::from_secs(60));
        }
    }
    use std::io::BufRead;
    for run in 1..=20 {
        let mut owner = Command::new(std::env::current_exe().unwrap())
            .args([
                "sftp::tests::killing_the_owner_ends_its_child_every_time",
                "--exact",
                "--nocapture",
                "--test-threads=1",
            ])
            .env(ROLE, "1")
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        // libtest prints "test <name> ... " first, on the same line.
        let line = io::BufReader::new(owner.stdout.take().unwrap())
            .lines()
            .map_while(Result::ok)
            .find(|l| l.contains("PID "))
            .unwrap();
        let pid: u32 = line.rsplit("PID ").next().unwrap().trim().parse().unwrap();
        let (h, created) = hold(pid);
        owner.kill().unwrap();
        owner.wait().unwrap();
        let ended = ends_within(h, 5000);
        println!("run {run}: ping {pid} created {created}: ended {ended}");
        assert!(
            ended,
            "run {run}: ping {pid} (created {created}) outlived its owner"
        );
    }
}

// ---- review-u11b fixes: a replace cut off mid-rename, prompts, VERSION ----

/// A `mem` server whose handler `wrap` can drop or change replies.
fn mem_session(
    files: &Files,
    wrap: impl FnMut(&mut Handler, u8, u32, &[u8]) -> Vec<u8> + Send + 'static,
) -> Mutex<Session> {
    let log = Arc::new(Mutex::new(Vec::new()));
    let mut inner = mem(files, &log, |_, _, _| false);
    let mut w = wrap;
    Mutex::new(fake(Box::new(move |t, id, body| {
        w(&mut inner, t, id, body)
    })))
}

fn rename_from(body: &[u8]) -> String {
    String::from_utf8_lossy(Buf(body).string().unwrap()).into_owned()
}

fn old_report() -> Files {
    Arc::new(Mutex::new(
        [("/d/report.txt".to_string(), b"old".to_vec())].into(),
    ))
}

fn replace_in(s: &Mutex<Session>) -> Result<u64, SessionError> {
    let cancel = AtomicBool::new(false);
    put_file(
        s,
        &mut &b"new"[..],
        "/d",
        "report.txt",
        true,
        &Progress {
            cancel: &cancel,
            progress: &|_| {},
        },
    )
}

fn unsure_text() -> String {
    let pid = std::process::id();
    crate::i18n::trf(
        "err.sftp_replace_unsure",
        &[
            ("name", &"report.txt"),
            ("old", &format!(".report.txt.old-{pid}")),
            ("new", &format!(".report.txt.part-{pid}")),
        ],
    )
}

/// U11B-01: before, the server carried out the aside rename, its reply was lost, and the error ("stopped answering")
/// named neither copy while no file had the name.
#[test]
fn a_reply_lost_after_the_aside_rename_names_where_both_copies_are() {
    let files = old_report();
    let s = mem_session(&files, |inner, t, id, body| {
        let out = inner(t, id, body);
        if t == 18 && rename_from(body) == "/d/report.txt" {
            Vec::new()
        } else {
            out
        }
    });
    let e = replace_in(&s).unwrap_err();
    assert_eq!(
        (e.kind(), e.to_string()),
        (io::ErrorKind::Other, unsure_text())
    );
    let pid = std::process::id();
    let f = files.lock().unwrap();
    assert!(
        f.contains_key(&format!("/d/.report.txt.old-{pid}"))
            && f.contains_key(&format!("/d/.report.txt.part-{pid}")),
        "{f:?}"
    );
}

/// U11B-02: before, the window closing (the abort) while the server stalled on the second rename gave an Interrupted
/// error, which the app drops as the person's own Cancel: no file under the name, and nothing said.
#[test]
fn closing_during_the_second_rename_names_both_copies_and_is_no_cancel() {
    let files = old_report();
    let s = mem_session(&files, |inner, t, id, body| {
        if t == 18 && rename_from(body).contains(".part-") {
            Vec::new()
        } else {
            inner(t, id, body)
        }
    });
    let abort = locked(&s).abort_flag();
    let e = std::thread::scope(|sc| {
        sc.spawn(|| {
            std::thread::sleep(Duration::from_millis(500));
            abort.store(true, Ordering::SeqCst);
        });
        replace_in(&s).unwrap_err()
    });
    assert_eq!(
        (e.kind(), e.to_string()),
        (io::ErrorKind::Other, unsure_text())
    );
}

#[test]
fn a_previous_uploads_recovery_file_is_not_truncated_or_removed() {
    let part = format!("/d/.report.txt.part-{}", std::process::id());
    let files: Files = Arc::new(Mutex::new([(part.clone(), b"saved".to_vec())].into()));
    let s = mem_session(&files, |inner, t, id, body| inner(t, id, body));
    assert!(replace_in(&s).is_err());
    assert_eq!(
        files.lock().unwrap().get(&part).map(Vec::as_slice),
        Some(&b"saved"[..])
    );
}

/// A `.report.txt.old-<pid>` left by a crash of a rexplorer with the same pid: the replace fails, the original stays.
#[test]
fn replace_whose_aside_name_is_taken_leaves_the_original() {
    let pid = std::process::id();
    let files: Files = Arc::new(Mutex::new(
        [
            ("/d/report.txt".to_string(), b"old".to_vec()),
            (format!("/d/.report.txt.old-{pid}"), b"older".to_vec()),
        ]
        .into(),
    ));
    let s = mem_session(&files, |inner, t, id, body| inner(t, id, body));
    assert!(replace_in(&s).is_err());
    assert_eq!(
        files.lock().unwrap().get("/d/report.txt").map(Vec::as_slice),
        Some(&b"old"[..])
    );
}

/// U11B-05: before, a server that offered posix-rename but answered it OP_UNSUPPORTED failed every replace.
#[test]
fn posix_rename_answered_unsupported_falls_back_to_the_aside_steps() {
    let (after, _, r) = replace_on(true, |op, _, _| op == "posix");
    assert!(r.is_ok(), "{r:?}");
    assert_eq!(after, [pair("/d/report.txt", "new")]);
}

/// U11B-08: truncated or lying VERSION tails neither panic nor turn posix-rename on (also run by the fuzz target).
#[test]
fn hostile_version_extensions_never_turn_on_posix_rename() {
    let posix = |ext: &[u8]| {
        let mut v = vec![2, 0, 0, 0, 3];
        v.extend_from_slice(ext);
        version_extensions(&v)
    };
    let mut full = string(b"posix-rename@openssh.com");
    full.extend(string(b"1"));
    assert_eq!(posix(&full), Some(true));
    assert_eq!(posix(&[]), Some(false));
    let mut lying = string(b"posix-rename@openssh.com");
    lying.extend([0, 0, 0, 9, b'1']);
    let mut odd = string(b"x");
    odd.extend(string(b"y"));
    odd.push(7);
    for ext in [vec![0xff, 0xff, 0xff, 0xff], lying, string(b"posix-rename@openssh.com"), odd] {
        assert_eq!(posix(&ext), Some(false), "{ext:02x?}");
    }
    assert_eq!(version_extensions(&[2, 0, 0, 0, 6]), None);
    assert_eq!(version_extensions(&[]), None);
    fuzz_check(
        &std::fs::read(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../fuzz/corpus/sftp_reply/version"
        ))
        .unwrap(),
    );
}

/// U11B-10: before, an MD5 fingerprint (`FingerprintHash md5` in the user's config) fell to one 300-character cut,
/// and a long host name pushed the fingerprint and the warning out of the box. ssh is now told to say SHA256, and a
/// question rexplorer does not parse is cut line by line.
#[test]
fn an_unparsed_host_key_question_keeps_its_fingerprint_and_warning() {
    let a = Address::parse("sftp://h/").unwrap();
    assert!(ssh_args(&a, Path::new(r"C:\kh")).iter().any(|x| x == "FingerprintHash=sha256"));
    let host = "a".repeat(200);
    let p = format!(
        "The authenticity of host '{host} (203.0.113.5)' can't be established\nbut keys of different type are already known for this host.\nRSA key fingerprint is MD5:12:34:56:78:9a:bc:de:f0:12:34:56:78:9a:bc:de:f0.\nAre you sure you want to continue connecting (yes/no)? "
    );
    let Prompt::Question(text) = classify(&p) else {
        panic!("{:?}", classify(&p))
    };
    for part in [
        "MD5:12:34:56:78:9a:bc:de:f0:12:34:56:78:9a:bc:de:f0",
        "but keys of different type are already known",
        "(yes/no)?",
    ] {
        assert!(text.contains(part), "{part} missing from {text}");
    }
    assert!(
        text.contains('\n') && !text.contains("\\n"),
        "real line breaks: {text}"
    );
}

/// U11B-07: `UpdateHostKeys ask` asks "(yes/no): ": a yes/no box with default No, not a masked password field.
#[test]
fn accept_updated_host_keys_is_a_yes_no_question() {
    assert!(matches!(
        classify("Accept updated hostkeys? (yes/no): "),
        Prompt::Question(_)
    ));
}

#[test]
fn session_error_keeps_the_kind_and_text() {
    let e = SessionError::from(io::Error::new(io::ErrorKind::NotFound, "gone"));
    assert_eq!(e.kind(), io::ErrorKind::NotFound);
    assert_eq!(e.to_string(), "gone");
}

#[test]
fn lease_timeout_and_cancellation_leave_the_current_owner_alive() {
    let s = Mutex::new(fake(Box::new(|_, id, _| status(id, FX_OK))));
    let mut owner = locked(&s);
    let timed_out = acquire(&s, &|| false, Duration::from_millis(25)).err().unwrap();
    assert_eq!(timed_out.kind(), io::ErrorKind::TimedOut);
    let polls = std::cell::Cell::new(0);
    let cancelled = lease(&s, &|| {
        polls.set(polls.get() + 1);
        polls.get() == 3
    })
    .err()
    .unwrap();
    assert_eq!(polls.get(), 3);
    assert_eq!(cancelled.kind(), io::ErrorKind::Interrupted);
    assert!(!owner.is_dead());
    owner.mkdir("/still-live").unwrap();
}

#[test]
fn lost_mutation_reply_is_not_a_local_cancel() {
    let mut s = fake(Box::new(|_, _, _| Vec::new()));
    s.timeout = Duration::from_millis(50);
    let err = s.mkdir("/unknown").unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::Other);
    assert!(s.is_dead());
    assert!(err.to_string().contains(crate::i18n::tr("err.sftp_commit_unknown")));
}

#[test]
fn reply_phase_cannot_restart_an_exhausted_deadline() {
    // Simulate an exhausted budget after writing; the reply phase must
    // not create another budget.
    let mut s = fake(Box::new(|_, _, _| Vec::new()));
    let deadline = Deadline::new(Duration::ZERO);
    let e = s.wait(&deadline, &|| false).unwrap_err();
    assert_eq!(e.kind(), io::ErrorKind::TimedOut);
    assert!(s.is_dead());
}

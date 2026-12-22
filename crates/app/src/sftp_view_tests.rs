use super::*;

/// U11-04 through the app's own Paste path: before, a server that allows REMOVE but refuses RENAME lost both
/// the original and the upload (REMOVE was sent for both). Now the original is never removed.
#[test]
fn replace_on_a_server_that_refuses_rename_keeps_the_original() {
    use std::io::{Read as _, Write as _};
    let (cr, mut sw) = std::io::pipe().unwrap();
    let (mut sr, cw) = std::io::pipe().unwrap();
    let removed = Arc::new(Mutex::new(Vec::<String>::new()));
    let log = removed.clone();
    let fr = |raw: &[u8]| {
        let mut v = (raw.len() as u32).to_be_bytes().to_vec();
        v.extend_from_slice(raw);
        v
    };
    let st = move |id: u32, code: u32| {
        let mut b = vec![101u8];
        b.extend(id.to_be_bytes());
        b.extend(code.to_be_bytes());
        b.extend(0u32.to_be_bytes());
        b.extend(0u32.to_be_bytes());
        fr(&b)
    };
    std::thread::spawn(move || {
        loop {
            let mut len = [0u8; 4];
            if sr.read_exact(&mut len).is_err() {
                return;
            }
            let mut p = vec![0u8; u32::from_be_bytes(len) as usize];
            if sr.read_exact(&mut p).is_err() {
                return;
            }
            let id = if p.len() >= 5 {
                u32::from_be_bytes(p[1..5].try_into().unwrap())
            } else {
                0
            };
            let path = || {
                let n = u32::from_be_bytes(p[5..9].try_into().unwrap()) as usize;
                String::from_utf8_lossy(&p[9..9 + n]).into_owned()
            };
            let out = match p[0] {
                1 => fr(&[2, 0, 0, 0, 3]),
                3 => {
                    let mut b = vec![102u8];
                    b.extend(id.to_be_bytes());
                    b.extend(1u32.to_be_bytes());
                    b.push(b'h');
                    fr(&b)
                }
                13 => {
                    log.lock().unwrap().push(path());
                    st(id, 0)
                }
                18 => st(id, 3), // SSH_FX_PERMISSION_DENIED
                _ => st(id, 0),
            };
            if sw.write_all(&out).is_err() {
                return;
            }
        }
    });
    let t = sftp::Transport {
        reader: Box::new(cr),
        writer: Box::new(cw),
        child: None,
        stderr: Default::default(),
    };
    let c: Conn = Arc::new(Mutex::new(
        Session::start(t, std::time::Duration::from_secs(5), &|| false).unwrap(),
    ));
    let local = std::env::temp_dir().join(format!("rexplorer-replace-{}.txt", std::process::id()));
    std::fs::write(&local, b"new").unwrap();
    let r = put(&c, &local, "/d", "report.txt", true, None, 0, &mut 0);
    let _ = std::fs::remove_file(&local);
    assert_eq!(r.unwrap_err().kind(), std::io::ErrorKind::PermissionDenied);
    assert_eq!(
        *removed.lock().unwrap(),
        [format!("/d/.report.txt.part-{}", std::process::id())],
        "only the upload is removed"
    );
}

/// U11-11: a server whose RENAME overwrites would replace `b.txt` without a question.
#[test]
fn rename_onto_another_rows_name_is_refused() {
    let rows = [entry("a.txt", false, 1, None), entry("B.txt", false, 1, None)];
    assert!(name_taken("b.TXT", 0, &rows));
    assert!(
        !name_taken("A.TXT", 0, &rows),
        "a change of case of the row itself"
    );
    assert!(!name_taken("c.txt", 0, &rows));
}

/// U11-06: before, a file whose size differed from the listing's was fetched again on every preview.
#[test]
fn a_preview_is_fetched_once() {
    let dir = std::env::temp_dir().join(format!("rexplorer-preview-once-{}", std::process::id()));
    assert!(first_fetch(&dir));
    assert!(
        !first_fetch(&dir),
        "the second preview of the same entry does not fetch again"
    );
    assert!(first_fetch(&dir.join("other")));
}

/// U11-10: a login to one server holds up only the tabs that open that server.
#[test]
fn a_login_waits_only_for_the_same_server() {
    let logins = Logins {
        busy: Mutex::new(Vec::new()),
        done: std::sync::Condvar::new(),
    };
    let a = logins.enter("u@a:22", &|| false).unwrap();
    let started = std::time::Instant::now();
    drop(logins.enter("u@b:22", &|| false).unwrap());
    assert!(
        started.elapsed() < std::time::Duration::from_millis(100),
        "another server does not wait"
    );
    assert!(
        logins
            .enter("u@a:22", &|| started.elapsed()
                > std::time::Duration::from_millis(300))
            .is_none(),
        "the same server waits"
    );
    std::thread::scope(|sc| {
        sc.spawn(|| {
            std::thread::sleep(std::time::Duration::from_millis(200));
            drop(a);
        });
        assert!(
            logins.enter("u@a:22", &|| false).is_some(),
            "and goes once that login ends"
        );
    });
}

/// Fetched files go to one folder a run, under a name that cannot be made ahead of it, and `cleanup_old` knows
/// that name for the run that left it.
#[test]
fn fetched_files_go_to_a_folder_made_for_this_run() {
    let (a, b) = (fetch_root().unwrap(), fetch_root().unwrap());
    assert_eq!(a, b);
    assert!(a.is_dir());
    let name = a.file_name().unwrap().to_string_lossy().into_owned();
    assert_eq!(
        rexplorer_core::install::run_pid(&name),
        Some(std::process::id()),
        "{name}"
    );
    assert!(
        std::fs::rename(&a, a.with_extension("away")).is_err(),
        "held for the run: it cannot be renamed away"
    );
    assert!(
        std::fs::create_dir_all(a.join("open").join("sftp-1")).is_ok(),
        "what goes inside is made as before"
    );
}

fn entry(name: &str, dir: bool, size: u64, mtime: Option<u32>) -> Entry {
    Entry {
        name: name.into(),
        dir,
        link: false,
        size,
        mtime,
    }
}

/// A read that finds nothing while files are offered (the clipboard held by another program) was a paste that
/// did nothing; it is now read again, and said when it never works.
#[test]
fn a_busy_clipboard_is_read_again() {
    let tries = std::cell::Cell::new(0);
    let busy_twice = || {
        tries.set(tries.get() + 1);
        if tries.get() <= 2 {
            Vec::new()
        } else {
            vec![r"C:\a.txt".to_string()]
        }
    };
    assert_eq!(
        rexplorer_core::dragdrop::read_again(busy_twice, || true),
        Some(vec![r"C:\a.txt".to_string()])
    );
    assert_eq!(tries.get(), 3);
    assert_eq!(
        rexplorer_core::dragdrop::read_again(Vec::new, || true),
        None,
        "never readable: said, not dropped"
    );
    assert_eq!(
        rexplorer_core::dragdrop::read_again(Vec::new, || false),
        Some(Vec::new()),
        "nothing offered: nothing to do"
    );
}

#[test]
fn details() {
    let f = entry("Photo.jpg", false, 1536 * 1024, Some(0));
    assert_eq!(SftpView::detail(&f, 0), "Photo.jpg");
    assert_eq!(SftpView::detail(&f, 1).len(), 16, "a local date and time");
    assert_eq!(SftpView::detail(&f, 2), "JPG file");
    assert_eq!(SftpView::detail(&f, 3), "1.5 MB");
    assert_eq!(SftpView::detail(&entry("d", true, 4096, None), 3), "");
    assert_eq!(
        SftpView::detail(&entry("d", true, 4096, None), 2),
        "File folder"
    );
}

#[test]
fn folders_first_then_the_column() {
    let mut rows = vec![
        entry("b.txt", false, 9, Some(2)),
        entry("Z", true, 0, Some(1)),
        entry("a.txt", false, 10, Some(3)),
        entry("c", true, 0, Some(9)),
    ];
    let names = |rows: &[Entry]| rows.iter().map(|e| e.name.clone()).collect::<Vec<_>>();
    sort_rows(&mut rows, 0, false);
    assert_eq!(names(&rows), ["c", "Z", "a.txt", "b.txt"]);
    sort_rows(&mut rows, 3, true);
    assert_eq!(names(&rows), ["Z", "c", "a.txt", "b.txt"]);
    sort_rows(&mut rows, 1, false);
    assert_eq!(names(&rows), ["Z", "c", "b.txt", "a.txt"]);
    assert_eq!(
        free_name(
            "New folder",
            &[entry("new folder", true, 0, None), entry("New folder (2)", true, 0, None)]
        ),
        "New folder (3)"
    );
}

#[test]
fn addresses_shown_never_hold_a_password() {
    let a = Address::parse("sftp://u@h:2222/home/u").unwrap();
    assert_eq!(
        sftp::parent(a.path.as_deref().unwrap()).map(|p| a.at(&p).to_url()).as_deref(),
        Some("sftp://u@h:2222/home")
    );
    assert_eq!(
        a.at(&sftp::join("/home/u", "x y")).to_url(),
        "sftp://u@h:2222/home/u/x%20y"
    );
    for typed in ["sftp://u:pw@h:2222/home", "SFTP://u:pw@h/", "sftp://u:p%40ss@[::1]:22/x"] {
        assert!(
            !crate::connect::redact(typed).contains("pw")
                && !crate::connect::redact(typed).contains("p%40ss"),
            "{typed}"
        );
    }
    assert_eq!(
        address("sftp://u:pw@h/").err().map(|e| e.message()),
        Some(tr("err.sftp_address_password").to_string())
    );
    assert_eq!(
        address("sftp://-oProxyCommand=x/").err().map(|e| e.message()),
        Some(tr("err.sftp_address").to_string())
    );
}

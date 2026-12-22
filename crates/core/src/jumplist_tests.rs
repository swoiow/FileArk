use super::*;

fn v(s: &[&str]) -> Vec<String> {
    s.iter().map(|s| s.to_string()).collect()
}

/// How Windows splits a command line (the rules Rust's own args follow).
fn argv(line: &str) -> Vec<String> {
    use windows::Win32::Foundation::{HLOCAL, LocalFree};
    use windows::Win32::UI::Shell::CommandLineToArgvW;
    unsafe {
        let mut n = 0;
        let p = CommandLineToArgvW(&HSTRING::from(line), &mut n);
        let out = (0..n as usize).map(|i| (*p.add(i)).to_string().unwrap()).collect();
        LocalFree(Some(HLOCAL(p as _)));
        out
    }
}

#[test]
fn folder_arg_quotes_paths_and_refuses_the_rest() {
    assert_eq!(
        folder_arg(r"C:\Users\a b").as_deref(),
        Some("\"C:\\Users\\a b\"")
    );
    assert_eq!(
        folder_arg(r"\\server\share").as_deref(),
        Some("\"\\\\server\\share\"")
    );
    // A root keeps its backslash through the command line's quoting rules.
    for root in [r"C:\", r"\\server\share\", r"C:\a\\"] {
        let arg = folder_arg(root).unwrap();
        assert_eq!(
            argv(&format!("rexplorer.exe {arg}")),
            [String::from("rexplorer.exe"), root.to_string()],
            "{arg}"
        );
    }
    assert_eq!(
        argv(&format!("x {}", folder_arg(r"C:\Users\a b").unwrap())),
        ["x", r"C:\Users\a b"]
    );
    for bad in [
        "::{20D04FE0-3AEA-1069-A2D8-08002B30309D}",
        "shell:Downloads",
        "relative",
        "C:\\a\"b",
        "C:\\a\nb",
        "",
    ] {
        assert_eq!(folder_arg(bad), None, "{bad:?}");
    }
}

#[test]
fn pick_splits_slots_skips_removed_duplicates_and_virtual_places() {
    let freq = v(&[r"C:\f1", r"C:\f2", r"C:\f3"]);
    let rec = v(&[r"c:\F1", r"C:\r1", "::{x}", r"C:\r2", r"C:\r3"]);
    let (f, r) = pick(&freq, &rec, &[], 4);
    assert_eq!((f, r), (v(&[r"C:\f1", r"C:\f2"]), v(&[r"C:\r1", r"C:\r2"])));
    // A removed entry stays out; the next one takes its place.
    let (f, r) = pick(&freq, &rec, &v(&["\"C:\\F2\""]), 4);
    assert_eq!((f, r), (v(&[r"C:\f1", r"C:\f3"]), v(&[r"C:\r1", r"C:\r2"])));
    // Fewer frequent folders leave their slots to recent ones; no recents give frequent all of them.
    assert_eq!(pick(&v(&[r"C:\f1"]), &rec, &[], 4).1.len(), 3);
    assert_eq!(pick(&freq, &[], &[], 2).0.len(), 2);
    assert_eq!(pick(&[], &[], &[], 10), (vec![], vec![]));
    assert_eq!(pick(&freq, &rec, &[], 0), (vec![], vec![]));
}

#[test]
fn titles_are_the_last_component_or_the_root() {
    assert_eq!(title_of(r"C:\Users\me\Documents"), "Documents");
    assert_eq!(title_of(r"C:\"), r"C:\");
    assert_eq!(title_of(r"\\server\share"), r"\\server\share");
}

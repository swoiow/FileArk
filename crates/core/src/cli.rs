//! Command-line parsing for the app, and the payload sent to an already running instance
//! (WM_COPYDATA). Pure Rust, no shell or Win32 calls (it only asks the filesystem whether a path is a file).
//!
//! Once it is the default file manager (`--register`), rexplorer is launched as `explorer.exe` too, so it takes Explorer's arguments: `/select,<path>`
//! (or `/select,` then the path), `/e,<path>`, `/root,<path>`, `/n`, `/separate` (switches may be chained with
//! commas), a file path (its folder opens with it selected), and paths with a trailing backslash or with the
//! trailing quote some callers leave (`"C:\"` arrives as `C:"`). A link of `LINKS` such as `ms-settings:` or
//! `shell:AppsFolder\<app>` that is the only argument, and an `/idlist` without a path, set `forward`; the caller then
//! asks `forward_of` about the raw command line, which decides what, if anything, reaches another program. A link
//! beside other arguments, and any other `scheme:` text, is a path the navigation refuses. Other switches are skipped.

use crate::i18n::trf;

#[derive(Debug, Default, PartialEq, Clone)]
pub struct Args {
    pub paths: Vec<String>,
    pub select: Option<String>,
    pub profile: Option<String>,
    pub new_tab: bool,
    pub register: bool,
    pub unregister: bool,
    pub recover: bool,
    pub search: Option<String>,
    pub help: bool,
    /// A standalone install: the program only, Explorer still opens folders.
    pub install: bool,
    pub uninstall: bool,
    /// The setup window: the install options as check boxes.
    pub setup: bool,
    /// With `--install` / `--uninstall` / `--register` / `--unregister`: no dialogs (package managers, the install
    /// scripts); the exit code is the result.
    pub quiet: bool,
    pub import_explorer: bool,
    /// With `--import-explorer`: also replace values the profile already changed.
    pub overwrite: bool,
    /// With `--install`: `--check-updates` / `--no-check-updates`, the answer to its update question.
    pub check_updates: Option<bool>,
    /// Keep an elevated token (drive-wide indexed search) instead of restarting under the desktop shell's.
    pub elevated: bool,
    /// Run the desktop context-menu helper (install starts it at sign-in).
    pub desktop: bool,
    /// Show the desktop's icons in a rexplorer window (opt-in).
    pub desktop_icons: bool,
    /// Not ours to handle: pass the whole command line to Windows Explorer and exit.
    pub forward: bool,
    /// A separate window that leaves the running one, and its session, alone.
    pub new_window: bool,
    /// Started again by Windows after a restart for an update: the saved tabs come back whatever restore_tabs says.
    pub restart: bool,
}

impl Args {
    /// A launch that names no place: Win+E, the taskbar icon, Start's File Explorer. A folder opened from another
    /// program names one.
    pub fn names_no_place(&self) -> bool {
        self.paths.is_empty()
            && self.select.is_none()
            && self.search.is_none()
            && !self.new_tab
            && !self.recover
            && !self.restart
    }
}

/// Explorer's comma-chained switches in one argument (`/n,/e,/select,C:\x`). An unknown switch, or one whose path is
/// missing, is skipped, as Explorer does. False for an `/idlist` without a path: only Explorer can read its handle.
fn explorer_switches(a: &str, it: &mut impl Iterator<Item = String>, out: &mut Args) -> bool {
    let mut rest = a.to_string();
    loop {
        let (switch, after) = match rest.split_once(',') {
            Some((s, r)) => (s.to_ascii_lowercase(), r.to_string()),
            None => (rest.to_ascii_lowercase(), String::new()),
        };
        match switch.as_str() {
            "/root" | "/select" => {
                let Some(path) = Some(after).filter(|p| !p.is_empty()).or_else(|| it.next()) else {
                    return true;
                };
                if path.starts_with('/') {
                    rest = path;
                    continue;
                }
                if switch == "/select" {
                    out.select = Some(clean(&path));
                } else {
                    out.paths.push(clean(&path));
                }
                return true;
            }
            // `/idlist,:<handle>:<process>,<path>`, as Windows' own commands write it: the path says it too.
            "/idlist" => {
                let path = after
                    .split_once(',')
                    .map(|(_, p)| p)
                    .filter(|p| !p.is_empty() && !p.starts_with('/'));
                return path.map(|p| out.paths.push(clean(p))).is_some();
            }
            // `/n`, `/e`, `/separate`: tabs stand in for windows, and every hand-off opens a new tab anyway.
            _ if after.is_empty() => return true,
            _ if after.starts_with('/') => rest = after,
            _ => {
                out.paths.push(clean(&after));
                return true;
            }
        }
    }
}

/// The link schemes whose own program may open them: typed in the address box (app address_run.rs) and, as
/// `explorer.exe` may stand for rexplorer, on the command line. Every other scheme is refused (`folder::is_place_name`).
pub const LINKS: [&str; 4] = ["http", "https", "mailto", "ms-settings"];

/// A link the command line may open by itself: one of `LINKS` judged as the address box does (something after the
/// colon, bare `ms-settings:` aside, which opens Settings), or `shell:AppsFolder\<app id>` with an id of letters,
/// digits and `._-!{}\` only. Never a space, a quote or a control character.
fn launchable(t: &str) -> bool {
    if t.chars().any(|c| c.is_whitespace() || c.is_control() || c == '"') {
        return false;
    }
    let lower = t.to_ascii_lowercase();
    if let Some(id) = lower.strip_prefix("shell:appsfolder\\") {
        return !id.is_empty()
            && !id.contains("..")
            && id.chars().all(|c| {
                c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '!' | '{' | '}' | '\\')
            });
    }
    lower == "ms-settings:"
        || LINKS.iter().any(|s| {
            lower
                .strip_prefix(s)
                .and_then(|r| r.strip_prefix(':'))
                .is_some_and(|r| !r.is_empty())
        })
}

/// What a forwarded command line may reach.
#[derive(Debug, PartialEq)]
pub enum Forward {
    /// A lone link, opened by itself (ShellExecute, the link as the file, no parameters).
    Link(String),
    /// Explorer's parameters for an `/idlist` line, rebuilt from its parts.
    Explorer(String),
}

/// Explorer's switches that may come with `/idlist` (none takes a name here).
const EXPLORER_SWITCHES: [&str; 6] = ["/n", "/e", "/root", "/select", "/separate", "/idlist"];

/// Judges the raw command line `tail` (after argv[0]), not our parsed arguments: Explorer splits a line its own way
/// (commas, `=`, quotes, spaces), so `https://a,x:y` is one argument here and two there. A lone `launchable` link,
/// in one pair of quotes or none; or a line whose every part, split at all of those, is a switch of
/// `EXPLORER_SWITCHES` or a `:<digits>:<digits>` handle, with `/idlist` among them: Explorer gets only those parts.
/// Anything else, None: nothing is started.
pub fn forward_of(tail: &str) -> Option<Forward> {
    let t = tail.trim_matches([' ', '\t']);
    let t = t.strip_prefix('"').and_then(|r| r.strip_suffix('"')).unwrap_or(t);
    if launchable(t) {
        return Some(Forward::Link(t.to_string()));
    }
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    let handle = |p: &str| {
        p.strip_prefix(':')
            .and_then(|r| r.split_once(':'))
            .is_some_and(|(a, b)| digits(a) && digits(b))
    };
    let parts: Vec<&str> =
        tail.split([' ', '\t', ',', '=', '"']).filter(|p| !p.is_empty()).collect();
    let known = parts
        .iter()
        .all(|p| EXPLORER_SWITCHES.contains(&p.to_ascii_lowercase().as_str()) || handle(p));
    (known && parts.iter().any(|p| p.eq_ignore_ascii_case("/idlist")))
        .then(|| Forward::Explorer(parts.join(",")))
}

/// Undoes callers' quoting artefacts: a trailing quote (`C:"` from `"C:\"`, with whatever spaces followed it on
/// the command line), a trailing backslash (kept on a drive root, which needs it).
fn clean(p: &str) -> String {
    let t = p.trim_end().trim_end_matches('"');
    let t = if t.len() > 3 {
        t.trim_end_matches('\\')
    } else {
        t
    };
    if t.len() == 2 && t.ends_with(':') {
        format!("{t}\\")
    } else {
        t.to_string()
    }
}

/// An existing file other than an archive the app browses: Explorer would show it selected in its folder.
fn is_plain_file(p: &str) -> bool {
    let lower = p.to_ascii_lowercase();
    !(lower.ends_with(".zip") || lower.ends_with(".rar")) && std::path::Path::new(p).is_file()
}

/// The command line after argv[0], as Windows passed it (for forwarding verbatim).
pub fn tail(cmdline: &str) -> &str {
    let rest = match cmdline.strip_prefix('"') {
        Some(r) => r.split_once('"').map_or("", |(_, after)| after),
        None => cmdline.split_once([' ', '\t']).map_or("", |(_, after)| after),
    };
    rest.trim_start_matches([' ', '\t'])
}

/// Value of `--name value` or `--name=value`; None when `a` is not that option.
fn long_value(
    a: &str,
    name: &str,
    it: &mut impl Iterator<Item = String>,
) -> Option<std::result::Result<String, String>> {
    if a == name {
        return Some(it.next().ok_or_else(|| trf("cli.err.needs_value", &[("option", &name)])));
    }
    a.strip_prefix(name)?.strip_prefix('=').map(|v| Ok(v.to_string()))
}

/// Parse arguments (without argv[0]).
pub fn parse<I: IntoIterator<Item = String>>(args: I) -> std::result::Result<Args, String> {
    let mut out = Args::default();
    let args: Vec<String> = args.into_iter().collect();
    // A link is opened only when it is the only argument; beside anything else it is a path, which the navigation
    // refuses ("Cannot open").
    if let [one] = args.as_slice()
        && launchable(one)
    {
        return Ok(Args {
            forward: true,
            ..Default::default()
        });
    }
    let mut it = args.into_iter();
    // An Explorer switch was seen: the caller is a program that starts explorer.exe, and what follows `/select,` is
    // a path it may not have quoted (Explorer splits at commas, not spaces).
    let mut explorer = false;
    while let Some(a) = it.next() {
        // A `%1` holding a quote splits into extra arguments: after the first path, `-` options are paths too
        // (Explorer's own `/` switches stay, Explorer accepts them anywhere and none changes the registry).
        if (!out.paths.is_empty() || explorer) && a.starts_with('-') {
            out.paths.push(clean(&a));
            continue;
        }
        if let Some(v) = long_value(&a, "--select", &mut it) {
            out.select = Some(v?);
            continue;
        }
        if let Some(v) = long_value(&a, "--profile", &mut it) {
            out.profile = Some(v?);
            continue;
        }
        if let Some(v) = long_value(&a, "--search", &mut it) {
            out.search = Some(v?);
            continue;
        }
        match a.as_str() {
            "--new-tab" | "-t" => out.new_tab = true,
            "--register" => out.register = true,
            "--unregister" => out.unregister = true,
            "--recover" => out.recover = true,
            "--install" => out.install = true,
            "--uninstall" => out.uninstall = true,
            "--setup" => out.setup = true,
            "--quiet" => out.quiet = true,
            "--import-explorer" => out.import_explorer = true,
            "--overwrite" => out.overwrite = true,
            "--check-updates" => out.check_updates = Some(true),
            "--no-check-updates" => out.check_updates = Some(false),
            "--elevated" => out.elevated = true,
            "--desktop" => out.desktop = true,
            "--desktop-icons" => out.desktop_icons = true,
            "--new-window" => out.new_window = true,
            "--restart" => out.restart = true,
            "-h" | "--help" => out.help = true,
            _ if a.starts_with('-') => {
                return Err(trf("cli.err.unknown_option", &[("option", &a)]));
            }
            _ if a.starts_with('/') && !explorer_switches(&a, &mut it, &mut out) => {
                return Ok(Args {
                    forward: true,
                    ..Default::default()
                });
            }
            _ if a.starts_with('/') => explorer = true,
            _ => out.paths.push(clean(&a)),
        }
    }
    if out.select.is_none()
        && let Some(i) = out.paths.iter().position(|p| is_plain_file(p))
    {
        out.select = Some(out.paths.remove(i));
    }
    Ok(out)
}

/// The release's setup file, `rexplorer-setup-<version>-<arch>.exe` (a browser may add ` (1)`).
pub fn is_setup_exe(exe: &std::path::Path) -> bool {
    exe.file_name()
        .is_some_and(|n| n.to_string_lossy().to_ascii_lowercase().starts_with("rexplorer-setup"))
}

/// Option column and the key of its description, in usage order. Only the description is translated.
const OPTS: [(&str, &str); 21] = [
    ("--select <path>", "cli.opt.select"),
    ("--profile <name>", "cli.opt.profile"),
    ("--new-tab, -t", "cli.opt.new_tab"),
    ("--search <text>", "cli.opt.search"),
    ("--register", "cli.opt.register"),
    ("--unregister", "cli.opt.unregister"),
    ("--setup", "cli.opt.setup"),
    ("--install", "cli.opt.install"),
    ("--uninstall", "cli.opt.uninstall"),
    ("--quiet", "cli.opt.quiet"),
    ("--check-updates", "cli.opt.check_updates"),
    ("--no-check-updates", "cli.opt.no_check_updates"),
    ("--import-explorer", "cli.opt.import_explorer"),
    ("--overwrite", "cli.opt.overwrite"),
    ("--recover", "cli.opt.recover"),
    ("--desktop", "cli.opt.desktop"),
    ("--desktop-icons", "cli.opt.desktop_icons"),
    ("--new-window", "cli.opt.new_window"),
    ("--restart", "cli.opt.restart"),
    ("--elevated", "cli.opt.elevated"),
    ("-h, --help", "cli.opt.help"),
];

/// Names a description may mention; they are never translated.
const NAMES: [(&str, &dyn std::fmt::Display); 10] = [
    ("path", &"<path>"),
    ("select", &"/select,<path>"),
    ("text", &"<text>"),
    ("programs", &r"%LOCALAPPDATA%\Programs"),
    ("install", &"--install"),
    ("uninstall", &"--uninstall"),
    ("register", &"--register"),
    ("unregister", &"--unregister"),
    ("import", &"--import-explorer"),
    ("ini", &"settings.ini"),
];

/// In a right-to-left language the command line and each option column sit between left-to-right marks (U+200E),
/// so a right-to-left paragraph keeps `--install` and `[options]` whole instead of moving their dashes and brackets.
fn usage_with(rtl: bool, describe: impl Fn(&'static str) -> String) -> String {
    let ltr = |t: &str| {
        if rtl {
            format!("\u{200E}{t}\u{200E}")
        } else {
            t.to_string()
        }
    };
    let mut s = ltr("rexplorer [options] [folder...]") + "\n";
    // Padded by the option column, so the descriptions line up whatever their length (the marks count as columns).
    let w = if rtl { 22 } else { 20 };
    for (opt, key) in OPTS {
        s.push_str(&format!("  {:<w$}{}\n", ltr(opt), describe(key)));
    }
    s
}

pub fn usage() -> String {
    usage_with(crate::i18n::is_rtl(), |k| trf(k, &NAMES))
}

#[cfg(test)]
fn usage_in(t: &crate::i18n::Table) -> String {
    usage_with(t.rtl(), |k| t.fmt(k, &NAMES))
}

/// Hand-off protocol version, the first line of the payload (`v=1`). Bump it when a line changes meaning.
pub const PROTOCOL: u32 = 1;

/// Serialise for WM_COPYDATA: one `key=value` per line.
pub fn payload(args: &Args) -> String {
    let mut s = format!("v={PROTOCOL}\n");
    // A value with a line break is left out: the receiver would read its second line as another key.
    let one_line = |v: &&String| !v.contains(['\n', '\r']);
    for p in args.paths.iter().filter(one_line) {
        s.push_str(&format!("path={p}\n"));
    }
    if let Some(p) = args.select.as_ref().filter(one_line) {
        s.push_str(&format!("select={p}\n"));
    }
    if let Some(q) = args.search.as_ref().filter(one_line) {
        s.push_str(&format!("search={q}\n"));
    }
    if args.new_tab {
        s.push_str("newtab=1\n");
    }
    s
}

/// The seeded test's and fuzz/'s checks: `tail`, `parse` and `parse_payload` never panic on junk, and a payload
/// made from `values` (line breaks dropped: the payload is line-based) reads back as the same arguments.
#[cfg(any(test, fuzzing))]
pub fn fuzz_check(line: &str, args: &[String], values: &[String], new_tab: bool) {
    assert!(line.ends_with(tail(line)), "{line:?}");
    let _ = parse(args.to_vec());
    let _ = parse_payload(line);
    match forward_of(tail(line)) {
        Some(Forward::Link(l)) => assert!(launchable(&l), "{line:?}"),
        Some(Forward::Explorer(e)) => assert!(
            e.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '/' | ',' | ':')),
            "{line:?}"
        ),
        None => {}
    }
    let v = |i: usize| values.get(i).map_or_else(String::new, |s| s.replace(['\n', '\r'], ""));
    let a = Args {
        paths: vec![v(0), v(1)],
        select: Some(v(2)),
        search: Some(v(3)),
        new_tab,
        ..Args::default()
    };
    assert_eq!(parse_payload(&payload(&a)), Some(a), "{values:?}");
}

/// None when the sender speaks another protocol version; a payload without a version line (an older build) is
/// accepted, its lines are a subset of today's.
pub fn parse_payload(text: &str) -> Option<Args> {
    let mut a = Args::default();
    for line in text.lines() {
        match line.split_once('=') {
            Some(("v", v)) if v != PROTOCOL.to_string() => return None,
            Some(("path", v)) => a.paths.push(v.to_string()),
            Some(("select", v)) => a.select = Some(v.to_string()),
            Some(("search", v)) => a.search = Some(v.to_string()),
            Some(("newtab", "1")) => a.new_tab = true,
            _ => {}
        }
    }
    Some(a)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(a: &[&str]) -> std::result::Result<Args, String> {
        parse(a.iter().map(|s| s.to_string()))
    }

    #[test]
    fn options_and_paths() {
        let a = p(&[
            "--profile",
            "work",
            "-t",
            "--register",
            "--unregister",
            "--recover",
            "-h",
            "C:\\a",
            "D:\\b",
        ])
        .unwrap();
        assert_eq!(a.paths, ["C:\\a", "D:\\b"]);
        assert_eq!(a.profile.as_deref(), Some("work"));
        assert!(a.new_tab && a.register && a.unregister && a.recover && a.help);
        assert!(p(&["--new-tab"]).unwrap().new_tab);
        assert!(p(&["--help"]).unwrap().help);
    }

    #[test]
    fn equals_forms() {
        let a = p(&["--select=C:\\x\\y.txt", "--profile=p", "--search=a b"]).unwrap();
        assert_eq!(a.select.as_deref(), Some("C:\\x\\y.txt"));
        assert_eq!(a.profile.as_deref(), Some("p"));
        assert_eq!(a.search.as_deref(), Some("a b"));
        assert_eq!(p(&["--search", "q"]).unwrap().search.as_deref(), Some("q"));
        assert_eq!(
            p(&["--select", "C:\\f"]).unwrap().select.as_deref(),
            Some("C:\\f")
        );
    }

    #[test]
    fn explorer_style() {
        assert_eq!(
            p(&["/select,C:\\f.txt"]).unwrap().select.as_deref(),
            Some("C:\\f.txt")
        );
        assert_eq!(
            p(&["/select,", "C:\\f.txt"]).unwrap().select.as_deref(),
            Some("C:\\f.txt")
        );
        assert_eq!(
            p(&["/SELECT,C:\\a b\\f.txt"]).unwrap().select.as_deref(),
            Some("C:\\a b\\f.txt")
        );
        let a = p(&["/e", "/n", "/root,C:\\r"]).unwrap();
        assert_eq!(a.paths, ["C:\\r"]);
        assert_eq!(a.select, None);
        assert_eq!(p(&["/e,C:\\x"]).unwrap().paths, ["C:\\x"]);
        assert_eq!(p(&["/n,/e,C:\\a,b"]).unwrap().paths, ["C:\\a,b"]);
        assert_eq!(
            p(&["/n,/e,/select,C:\\f.txt"]).unwrap().select.as_deref(),
            Some("C:\\f.txt")
        );
        assert_eq!(p(&["/separate,C:\\x"]).unwrap().paths, ["C:\\x"]);
        assert_eq!(p(&["/e,"]).unwrap(), Args::default());
        assert!(!p(&["/n"]).unwrap().forward);
    }

    #[test]
    fn explorer_names_and_artefacts() {
        // "C:\" through the C runtime's quoting arrives as C:" ; a trailing backslash goes except on a root.
        assert_eq!(p(&["C:\""]).unwrap().paths, ["C:\\"]);
        assert_eq!(p(&["C:\\"]).unwrap().paths, ["C:\\"]);
        assert_eq!(p(&["C:"]).unwrap().paths, ["C:\\"]);
        assert_eq!(p(&["C:\\Users\\"]).unwrap().paths, ["C:\\Users"]);
        assert_eq!(p(&["C:\\Users\\x\""]).unwrap().paths, ["C:\\Users\\x"]);
        assert_eq!(p(&["C:\\Users\\x\" "]).unwrap().paths, ["C:\\Users\\x"]);
        assert_eq!(p(&["/e,C:\""]).unwrap().paths, ["C:\\"]);
        for n in [
            "shell:Downloads",
            "shell:::{20D04FE0-3AEA-1069-A2D8-08002B30309D}",
            "::{20D04FE0-3AEA-1069-A2D8-08002B30309D}",
            "\\\\server\\share",
            "ftp://h/x",
        ] {
            assert_eq!(p(&[n]).unwrap().paths, [n], "{n}");
        }
        assert_eq!(
            p(&["\\\\server\\share\\"]).unwrap().paths,
            ["\\\\server\\share"]
        );
        assert_eq!(p(&[]).unwrap(), Args::default());
    }

    #[test]
    fn a_file_opens_its_folder_selected() {
        let dir = std::env::temp_dir().join(format!("rexplorer-cli-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("a.txt");
        std::fs::write(&f, "x").unwrap();
        let fs = f.display().to_string();
        let a = p(&[fs.as_str()]).unwrap();
        assert_eq!((a.paths.len(), a.select.as_deref()), (0, Some(fs.as_str())));
        let ds = dir.display().to_string();
        assert_eq!(p(&[ds.as_str()]).unwrap().paths, std::slice::from_ref(&ds));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_file_over_260_characters_opens_its_folder_selected() {
        let root = std::env::temp_dir().join(format!("rexplorer-cli-long-{}", std::process::id()));
        let dir = (0..6).fold(root.clone(), |d, i| {
            d.join(format!("{i}-{}", "x".repeat(50)))
        });
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("a.txt");
        std::fs::write(&f, "x").unwrap();
        let fs = f.display().to_string();
        assert!(fs.len() > 260, "{}", fs.len());
        let a = p(&[fs.as_str()]).unwrap();
        let _ = std::fs::remove_dir_all(&root);
        assert_eq!((a.paths.len(), a.select.as_deref()), (0, Some(fs.as_str())));
    }

    #[test]
    fn forwarded_to_explorer() {
        // `forward` asks the caller to judge the raw line (`forward_of`); a link counts only when it is alone.
        for a in [
            &["/idlist,:123:456"][..],
            &["/root,/idlist,:1:2"],
            &["ms-settings:display"],
            &["ms-settings:"],
            &["https://example.com"],
            &["shell:AppsFolder\\Microsoft.WindowsCalculator_8wekyb3d8bbwe!App"],
            &["C:\\x", "/idlist,1"],
        ] {
            assert_eq!(
                p(a).unwrap(),
                Args {
                    forward: true,
                    ..Default::default()
                },
                "{a:?}"
            );
        }
        // Beside anything else a link is a path, which the navigation refuses.
        for a in [
            &["rexprobe-e:g1", "shell:AppsFolder\\rexplorer.bogus!x"][..],
            &["https://example.com", "C:\\x"],
            &["--new-tab", "ms-settings:"],
            &["https://a b"],
            &["shell:AppsFolder\\..\\x"],
            &["http:"],
        ] {
            let got = p(a).unwrap();
            assert!(!got.forward && !got.paths.is_empty(), "{a:?} {got:?}");
        }
    }

    #[test]
    fn an_unknown_switch_is_skipped_and_an_idlist_with_a_path_is_that_path() {
        for a in [&["/zzz"][..], &["/select,"], &["/select"], &["/root,"], &["/zzz,/n"]] {
            assert_eq!(p(a).unwrap(), Args::default(), "{a:?}");
        }
        for a in [
            &["/zzz", "/e,C:\\x"][..],
            &["/zzz,C:\\x"],
            &["/idlist,:1:2,C:\\x"],
            &["/separate,/idlist,:1:2,C:\\x\\"],
            &["/root,/e,C:\\x"],
        ] {
            assert_eq!(
                p(a).unwrap(),
                Args {
                    paths: vec!["C:\\x".into()],
                    ..Default::default()
                },
                "{a:?}"
            );
        }
        // A link after a switch is a path too, which the navigation refuses.
        for a in ["/root,shell:AppsFolder\\a!b", "/e,https://h", "/idlist,:1:2,ms-settings:x"] {
            let got = p(&[a]).unwrap();
            assert!(!got.forward && got.paths.len() == 1, "{a} {got:?}");
        }
    }

    #[test]
    fn only_a_lone_link_or_a_plain_idlist_line_reaches_another_program() {
        let link = |s: &str| Some(Forward::Link(s.to_string()));
        let line = |s: &str| Some(Forward::Explorer(s.to_string()));
        // What Start, the taskbar, installers and the shell pass to `explorer.exe`.
        assert_eq!(
            forward_of("ms-settings:display"),
            link("ms-settings:display")
        );
        assert_eq!(forward_of("ms-settings:"), link("ms-settings:"));
        assert_eq!(
            forward_of("\"https://example.com/a?b=1\" "),
            link("https://example.com/a?b=1")
        );
        assert_eq!(
            forward_of("mailto:me@example.com"),
            link("mailto:me@example.com")
        );
        // Opened by itself, Explorer never splits it: the link's program gets the whole text as one link.
        assert_eq!(
            forward_of("https://a,rexprobe-e:b"),
            link("https://a,rexprobe-e:b")
        );
        assert_eq!(
            forward_of("shell:AppsFolder\\Microsoft.WindowsCalculator_8wekyb3d8bbwe!App"),
            link("shell:AppsFolder\\Microsoft.WindowsCalculator_8wekyb3d8bbwe!App")
        );
        assert_eq!(forward_of("/idlist,:123:456"), line("/idlist,:123:456"));
        assert_eq!(
            forward_of("/separate,/idlist,:123:456,"),
            line("/separate,/idlist,:123:456")
        );
        assert_eq!(
            forward_of("/n /e,/root,/IDLIST,:1:2"),
            line("/n,/e,/root,/IDLIST,:1:2")
        );
        assert_eq!(
            forward_of("\"/select,/idlist,:1:2\""),
            line("/select,/idlist,:1:2")
        );
        // Item 59's lines, the comma, `=` and quote forms, and anything else beside a link or `/idlist`: nothing.
        for bad in [
            "rexprobe-e:g1 shell:AppsFolder\\rexplorer.bogus!x",
            "rexprobe-e:g2 /idlist,:0:0",
            "rexprobe-e:g4 /e,/root,shell:AppsFolder\\rexplorer.bogus!x",
            "https-like-probe://a,rexprobe-e:b",
            "shell:AppsFolder\\rexplorer.bogus!x,rexprobe-e:b",
            "/idlist,:0:0,rexprobe-e:b",
            "/idlist=rexprobe-e:b",
            "\"/idlist,:0:0\"rexprobe-e:b",
            "/idlist,:0:0 C:\\Windows",
            "/zzz",
            "/zzz,rexprobe-e:b",
            "/select,",
            "/idlist,1",
            "/idlist,:1:2x",
            "/idlist,:1:2\nrexprobe-e:b",
            "\"https://a\" \"b\"",
            "\"https://a b\"",
            "https://a\tb",
            "\"https://a",
            "rexprobe-e:x",
            "shell:AppsFolder\\",
            "shell:AppsFolder\\..\\..\\x",
            "shell:AppsFolder\\{6D809377-6AF0-444B-8957-A3773F02200E}\\a b\\x.exe",
            "http:",
            "",
        ] {
            assert_eq!(forward_of(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn other_schemes_are_not_handed_to_explorer() {
        // They stay paths, which the navigation refuses (folder::is_place_name): Explorer would start their program.
        for s in [
            "ms-msdt:/id x",
            "search-ms:query=x",
            "javascript:x",
            "vbscript:x",
            "rexprobe-none:x",
            "x.cmd::$DATA",
        ] {
            let a = p(&[s]).unwrap();
            assert!(!a.forward && a.paths == [s], "{s}");
            let sel = format!("/select,{s}");
            let a = p(&[sel.as_str()]).unwrap();
            assert!(!a.forward && a.select.as_deref() == Some(s), "/select,{s}");
            assert!(!crate::folder::is_place_name(s), "{s}");
        }
    }

    #[test]
    fn command_line_tail() {
        assert_eq!(
            tail(r#""C:\a b\rexplorer.exe" /idlist,:1:2 x"#),
            "/idlist,:1:2 x"
        );
        assert_eq!(
            tail(r#"rexplorer.exe   "/select,C:\x""#),
            r#""/select,C:\x""#
        );
        assert_eq!(tail("rexplorer.exe"), "");
        assert_eq!(tail(r#""C:\rexplorer.exe""#), "");
    }

    #[test]
    fn options_after_a_path_are_paths() {
        let a = p(&["C:\\x", "--uninstall", "--profile"]).unwrap();
        assert!(!a.uninstall && a.profile.is_none());
        assert_eq!(a.paths, ["C:\\x", "--uninstall", "--profile"]);
        // The same after an Explorer switch, which sets no path of its own: an unquoted `/select,` path with spaces.
        for first in ["/select,C:\\dl\\a", "/n", "/e,/select,C:\\dl\\a"] {
            let a = p(&[first, "--uninstall", "--quiet", "--import-explorer"]).unwrap();
            assert!(
                !a.uninstall && !a.quiet && !a.import_explorer && !a.forward,
                "{first}"
            );
            assert_eq!(
                a.paths,
                ["--uninstall", "--quiet", "--import-explorer"],
                "{first}"
            );
        }
        // Options before the switch are the caller's own.
        assert!(p(&["--new-tab", "/select,C:\\dl\\a"]).unwrap().new_tab);
    }

    #[test]
    fn errors() {
        assert_eq!(p(&["--bogus"]).unwrap_err(), "unknown option: --bogus");
        assert!(p(&["--select"]).is_err());
        assert!(p(&["--profile"]).is_err());
        let a = p(&["--install", "--uninstall"]).unwrap();
        assert!(a.install && a.uninstall && !a.forward);
    }

    #[test]
    fn import_explorer_flags() {
        let a = p(&["--import-explorer", "--overwrite"]).unwrap();
        assert!(a.import_explorer && a.overwrite && !a.forward);
        let a = p(&["--import-explorer"]).unwrap();
        assert!(a.import_explorer && !a.overwrite);
        assert!(p(&["--elevated"]).unwrap().elevated && !p(&[]).unwrap().elevated);
        assert!(p(&["--desktop"]).unwrap().desktop && !p(&[]).unwrap().desktop);
    }

    #[test]
    fn payload_round_trip() {
        let a = Args {
            paths: vec!["C:\\a".into(), "D:\\b c".into()],
            select: Some("C:\\a\\f.txt".into()),
            search: Some("x=y".into()),
            new_tab: true,
            ..Default::default()
        };
        assert!(payload(&a).starts_with("v=1\n"));
        assert_eq!(parse_payload(&payload(&a)), Some(a));
        assert_eq!(parse_payload("junk\nfoo=bar\n"), Some(Args::default()));
    }

    #[test]
    fn payload_leaves_out_a_value_with_a_line_break() {
        let a = Args {
            paths: vec!["C:\\a\nselect=C:\\secret".into(), "C:\\b".into()],
            search: Some("x\rnewtab=1".into()),
            ..Default::default()
        };
        assert_eq!(
            parse_payload(&payload(&a)),
            Some(Args {
                paths: vec!["C:\\b".into()],
                ..Default::default()
            })
        );
    }

    #[test]
    fn payload_without_version_is_accepted_and_other_versions_rejected() {
        let old = parse_payload("path=C:\\x\nnewtab=1\n").unwrap();
        assert!(old.new_tab && old.paths == ["C:\\x"]);
        assert_eq!(parse_payload("v=0\npath=C:\\x\n"), None);
        assert_eq!(parse_payload(&format!("v={}\n", PROTOCOL + 1)), None);
        assert_eq!(parse_payload("v=\n"), None);
    }

    /// Every documented flag and Explorer-style form sets exactly its own field and nothing else.
    #[test]
    fn each_flag_sets_exactly_its_field() {
        let d = Args::default;
        let cases: Vec<(Vec<&str>, Args)> = vec![
            (
                vec!["--select", "C:\\x"],
                Args {
                    select: Some("C:\\x".into()),
                    ..d()
                },
            ),
            (
                vec!["--select=C:\\x"],
                Args {
                    select: Some("C:\\x".into()),
                    ..d()
                },
            ),
            (
                vec!["/select,C:\\x"],
                Args {
                    select: Some("C:\\x".into()),
                    ..d()
                },
            ),
            (
                vec!["/select,", "C:\\x"],
                Args {
                    select: Some("C:\\x".into()),
                    ..d()
                },
            ),
            (
                vec!["--profile", "w"],
                Args {
                    profile: Some("w".into()),
                    ..d()
                },
            ),
            (
                vec!["--profile=w"],
                Args {
                    profile: Some("w".into()),
                    ..d()
                },
            ),
            (
                vec!["--new-tab"],
                Args {
                    new_tab: true,
                    ..d()
                },
            ),
            (
                vec!["-t"],
                Args {
                    new_tab: true,
                    ..d()
                },
            ),
            (
                vec!["--search", "q"],
                Args {
                    search: Some("q".into()),
                    ..d()
                },
            ),
            (
                vec!["--search=q"],
                Args {
                    search: Some("q".into()),
                    ..d()
                },
            ),
            (
                vec!["--register"],
                Args {
                    register: true,
                    ..d()
                },
            ),
            (
                vec!["--unregister"],
                Args {
                    unregister: true,
                    ..d()
                },
            ),
            (
                vec!["--install"],
                Args {
                    install: true,
                    ..d()
                },
            ),
            (
                vec!["--uninstall"],
                Args {
                    uninstall: true,
                    ..d()
                },
            ),
            (vec!["--quiet"], Args { quiet: true, ..d() }),
            (
                vec!["--install", "--quiet"],
                Args {
                    install: true,
                    quiet: true,
                    ..d()
                },
            ),
            (
                vec!["--import-explorer"],
                Args {
                    import_explorer: true,
                    ..d()
                },
            ),
            (
                vec!["--overwrite"],
                Args {
                    overwrite: true,
                    ..d()
                },
            ),
            (
                vec!["--check-updates"],
                Args {
                    check_updates: Some(true),
                    ..d()
                },
            ),
            (
                vec!["--no-check-updates"],
                Args {
                    check_updates: Some(false),
                    ..d()
                },
            ),
            (
                vec!["--recover"],
                Args {
                    recover: true,
                    ..d()
                },
            ),
            (
                vec!["--elevated"],
                Args {
                    elevated: true,
                    ..d()
                },
            ),
            (
                vec!["--desktop"],
                Args {
                    desktop: true,
                    ..d()
                },
            ),
            (
                vec!["--desktop-icons"],
                Args {
                    desktop_icons: true,
                    ..d()
                },
            ),
            (
                vec!["--new-window"],
                Args {
                    new_window: true,
                    ..d()
                },
            ),
            (vec!["-h"], Args { help: true, ..d() }),
            (vec!["--help"], Args { help: true, ..d() }),
            (
                vec!["/e,C:\\x"],
                Args {
                    paths: vec!["C:\\x".into()],
                    ..d()
                },
            ),
            (
                vec!["/root,C:\\x"],
                Args {
                    paths: vec!["C:\\x".into()],
                    ..d()
                },
            ),
            (vec!["/n"], d()),
            (vec!["/separate"], d()),
            (
                vec!["C:\\x\\"],
                Args {
                    paths: vec!["C:\\x".into()],
                    ..d()
                },
            ),
            (
                vec!["/idlist,1"],
                Args {
                    forward: true,
                    ..d()
                },
            ),
            (
                vec!["ms-settings:"],
                Args {
                    forward: true,
                    ..d()
                },
            ),
        ];
        for (argv, want) in cases {
            assert_eq!(p(&argv).unwrap(), want, "{argv:?}");
        }
    }

    #[test]
    fn desktop_icons_flag() {
        let a = p(&["--desktop-icons"]).unwrap();
        assert!(a.desktop_icons && !a.desktop);
        let a = p(&["--desktop"]).unwrap();
        assert!(a.desktop && !a.desktop_icons);
        let a = p(&[]).unwrap();
        assert!(!a.desktop && !a.desktop_icons);
    }

    #[test]
    fn only_a_launch_without_a_place_names_none() {
        assert!(parse(Vec::<String>::new()).unwrap().names_no_place());
        for some in [
            vec![r"C:\x"],
            vec![r"/select,C:\x"],
            vec!["--search", "a"],
            vec!["--recover"],
            vec!["--restart"],
        ] {
            assert!(
                !parse(some.iter().map(|s| s.to_string())).unwrap().names_no_place(),
                "{some:?}"
            );
        }
    }

    #[test]
    fn new_window_flag() {
        let a = p(&["--new-window", "C:\\x"]).unwrap();
        assert!(a.new_window && a.paths == ["C:\\x"]);
        assert!(
            !parse_payload(&payload(&Args {
                new_window: true,
                ..Default::default()
            }))
            .unwrap()
            .new_window
        );
    }

    #[test]
    fn only_the_setup_file_name_opens_setup() {
        let is = |n: &str| is_setup_exe(&std::path::Path::new(r"C:\rexplorer-setup").join(n));
        assert!(is("rexplorer-setup-1.4.0-x64.exe") && is("Rexplorer-Setup-1.4.0-arm64 (1).exe"));
        assert!(
            !is("rexplorer.exe") && !is("rexplorer-1.4.0-x64.exe"),
            "neither the program nor Update now's exe, whatever the folder"
        );
        assert!(p(&["--setup"]).unwrap().setup && !p(&[]).unwrap().setup);
    }

    #[test]
    fn usage_mentions_every_option() {
        let u = usage();
        assert!(u.starts_with("rexplorer [options] [folder...]\n"));
        for o in [
            "--select",
            "/select,",
            "--profile",
            "--new-tab",
            "-t",
            "--register",
            "--unregister",
            "--setup",
            "--install",
            "--uninstall",
            "--quiet",
            "--import-explorer",
            "--overwrite",
            "--check-updates",
            "--no-check-updates",
            "--recover",
            "--elevated",
            "--desktop",
            "--desktop-icons",
            "--new-window",
            "--search",
            "-h",
            "--help",
        ] {
            assert!(u.contains(o), "{o}");
        }
    }

    fn flags(u: &str) -> std::collections::BTreeSet<String> {
        // A comma after a flag belongs to the sentence, and not every language writes it as `,` (Arabic uses `،`).
        u.split(|c: char| !(c.is_ascii_alphanumeric() || c == '-' || c == '/' || c == ','))
            .filter(|w| w.starts_with("--") || w.starts_with('/'))
            .map(|w| w.trim_end_matches(',').to_string())
            .collect()
    }

    #[test]
    fn translated_usage_keeps_every_option() {
        for text in [crate::i18n::ES, crate::i18n::AR] {
            let (en, sp) = (usage(), usage_in(&crate::i18n::Table::new(Some(text))));
            assert_ne!(en, sp, "the translated table is used");
            assert_eq!(flags(&en), flags(&sp));
            assert!(flags(&sp).len() >= 15);
            let first = if text == crate::i18n::AR {
                "\u{200E}rexplorer [options] [folder...]\u{200E}\n"
            } else {
                "rexplorer [options] [folder...]\n"
            };
            assert!(sp.starts_with(first), "{sp}");
            if text == crate::i18n::AR {
                assert!(
                    sp.lines().skip(1).all(|l| l.starts_with("  \u{200E}-")),
                    "every option column is marked left to right: {sp}"
                );
            }
            for o in [
                "-t",
                "-h",
                "<path>",
                "<text>",
                "/select,<path>",
                r"%LOCALAPPDATA%\Programs",
                "settings.ini",
            ] {
                assert!(sp.contains(o), "{o}");
            }
        }
    }

    #[test]
    fn every_opt_key_has_a_usage_line_and_back() {
        let keys: Vec<String> = crate::i18n::Table::parse(crate::i18n::EN)
            .into_keys()
            .filter(|k| k.starts_with("cli.opt."))
            .collect();
        assert_eq!(keys.len(), OPTS.len());
        assert!(
            OPTS.iter().all(|(_, k)| keys.iter().any(|x| x == k)),
            "{keys:?}"
        );
        let u = usage();
        for (name, _) in OPTS {
            assert!(
                u.lines().any(|l| l.trim_start().starts_with(name)),
                "{name}"
            );
        }
        assert_eq!(u.lines().count(), OPTS.len() + 1);
    }

    #[test]
    fn usage_columns_align_in_every_language() {
        for table in
            [None, Some(crate::i18n::ES), Some(crate::i18n::AR)].map(crate::i18n::Table::new)
        {
            for l in usage_in(&table).lines().skip(1) {
                let l = &l.replacen('\u{200E}', "", 2);
                assert!(l.starts_with("  -"), "{l}");
                assert_eq!(l.chars().nth(21), Some(' '), "{l}");
                assert_ne!(l.chars().nth(22), Some(' '), "{l}");
            }
        }
    }

    /// The help says which flag only installs the program and which one takes Explorer's place.
    #[test]
    fn help_separates_install_from_taking_over() {
        let u = usage();
        let line =
            |opt: &str| u.lines().find(|l| l.trim_start().starts_with(opt)).unwrap().to_string();
        assert!(
            line("--install").contains("Explorer still opens folders"),
            "{u}"
        );
        assert!(line("--register").contains("default file manager"), "{u}");
        assert!(
            line("--unregister").contains("back to Windows Explorer")
                && line("--unregister").contains("--register"),
            "{u}"
        );
        assert!(line("--uninstall ").contains("back to Explorer"), "{u}");
        let quiet = line("--quiet");
        assert!(
            ["--install", "--uninstall", "--register", "--unregister", "--import-explorer"]
                .iter()
                .all(|f| quiet.contains(f)),
            "{quiet}"
        );
        let a = p(&["--register", "--quiet"]).unwrap();
        assert!(a.register && a.quiet && !a.install);
        for opt in ["--check-updates ", "--no-check-updates"] {
            assert!(line(opt).contains("--install"), "{u}");
        }
        let a = p(&["--install", "--quiet", "--no-check-updates"]).unwrap();
        assert!(a.install && a.quiet && a.check_updates == Some(false));
    }

    #[test]
    fn argument_errors_carry_the_option() {
        assert_eq!(p(&["--select"]).unwrap_err(), "--select needs a value");
        assert_eq!(p(&["--nope=1"]).unwrap_err(), "unknown option: --nope=1");
    }

    #[test]
    fn fuzz_command_line_and_payload() {
        for seed in 0..500 {
            let mut r = crate::fuzz::Rng::new(seed);
            let line = r.text(crate::fuzz::TOKENS, 20);
            let args: Vec<String> =
                (0..r.below(6)).map(|_| r.text(crate::fuzz::TOKENS, 6)).collect();
            let values: Vec<String> = (0..4).map(|_| r.text(crate::fuzz::TOKENS, 6)).collect();
            fuzz_check(&line, &args, &values, seed % 2 == 0);
        }
    }
}

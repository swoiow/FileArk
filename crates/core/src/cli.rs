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

/// Why the command line is refused; the text is the message shown, already in the user's language.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CliError(String);

impl std::fmt::Display for CliError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for CliError {}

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
) -> Option<std::result::Result<String, CliError>> {
    if a == name {
        return Some(
            it.next()
                .ok_or_else(|| CliError(trf("cli.err.needs_value", &[("option", &name)]))),
        );
    }
    a.strip_prefix(name)?.strip_prefix('=').map(|v| Ok(v.to_string()))
}

/// Parse arguments (without argv[0]).
pub fn parse<I: IntoIterator<Item = String>>(args: I) -> std::result::Result<Args, CliError> {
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
                return Err(CliError(trf("cli.err.unknown_option", &[("option", &a)])));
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
#[path = "cli_tests.rs"]
mod tests;

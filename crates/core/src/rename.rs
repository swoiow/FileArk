//! "Rename several": new names built from a pattern, then find and replace, then a change of case; what would stop
//! each rename; and the order that lets names be swapped or chained. Pure: the caller reads the disk.

use std::collections::{HashMap, HashSet};

/// The longest find text, a regular expression's included: a longer one is refused as the user types.
pub const MAX_FIND: usize = 1000;
/// The longest Replace and Pattern texts the dialog takes: a file name holds 255 units.
pub const MAX_TEXT: usize = 255;
/// Where a new name stops growing, in bytes: no legal name is longer (255 UTF-16 units are 765 bytes at most), so a
/// row that reaches it is `TooLong` whatever comes after.
const MAX_ROW: usize = 1024;
/// The compiled size a find expression may have. Matching costs time in proportion to it, for every name at every
/// keystroke; it also keeps a pattern such as `(a{1000}){1000}` from taking the memory.
const MAX_REGEX: usize = 1 << 14;
/// How long one preview may take: it is built on the window's thread at every keystroke. Past it the names are not
/// worked out and nothing may be renamed (`Preview::slow`). 100,000 ordinary names with an everyday expression take
/// under a second in a release build; input built to be slow took a minute.
const BUDGET: std::time::Duration = std::time::Duration::from_secs(2);

/// One item to rename, as read when the dialog opened.
#[derive(Clone, Debug, Default)]
pub struct Item {
    pub path: String,
    pub folder: bool,
    /// Its modified date, `yyyy-mm-dd`.
    pub date: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Case {
    #[default]
    Keep,
    Lower,
    Upper,
    Title,
}

/// What the dialog's fields say.
#[derive(Clone, Debug)]
pub struct Rules {
    /// Text with `{name}` (the old name without its extension), `{ext}`, `{n}`, `{date}` and `{parent}`.
    pub pattern: String,
    /// `{n}`: the first item's number, what each next one adds, and at least this many digits (zeros in front).
    pub start: i64,
    pub step: i64,
    pub digits: usize,
    pub find: String,
    pub replace: String,
    pub match_case: bool,
    /// `find` is a regular expression and `replace` may name its groups (`$1`).
    pub regex: bool,
    pub case: Case,
}

impl Default for Rules {
    fn default() -> Self {
        Rules {
            pattern: "{name}".into(),
            start: 1,
            step: 1,
            digits: 1,
            find: String::new(),
            replace: String::new(),
            match_case: false,
            regex: false,
            case: Case::Keep,
        }
    }
}

/// Why an item cannot take its new name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Problem {
    Empty,
    /// One of `\ / : * ? " < > |` or a control character.
    BadChar,
    TrailingDotOrSpace,
    /// CON, NUL, COM1 and the other device names, with or without an extension.
    Device,
    /// Over 255 units, or the whole path would grow past MAX_PATH.
    TooLong,
    /// The folder holds the name, and that item is not being renamed away.
    Exists,
    /// Another item of the batch would get the same name.
    Duplicate,
}

/// An item's new name, whether it differs from the old one, and what stops it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Row {
    pub new: String,
    pub changed: bool,
    pub problem: Option<Problem>,
}

/// A row per item, in the items' order.
#[derive(Debug, Default)]
pub struct Preview {
    pub rows: Vec<Row>,
    /// The regular expression does not compile (or is too long): why; nothing may be renamed.
    pub bad_regex: Option<String>,
    /// The names took longer than `BUDGET`: the rows not reached keep their old names; nothing may be renamed.
    pub slow: bool,
}

impl Preview {
    /// Whether OK may rename: something changes, and nothing stops it.
    pub fn ok(&self) -> bool {
        !self.slow
            && self.bad_regex.is_none()
            && self.rows.iter().any(|r| r.changed)
            && self.rows.iter().all(|r| r.problem.is_none())
    }
}

/// A path's (file name, folder).
pub fn split_path(path: &str) -> (&str, &str) {
    match path.rfind('\\') {
        Some(i) => (&path[i + 1..], &path[..i]),
        None => (path, ""),
    }
}

/// (stem, extension without its dot): a folder, and a name whose only dot is its first character, have none.
fn split_ext(name: &str, folder: bool) -> (&str, &str) {
    match name.rfind('.') {
        Some(i) if i > 0 && !folder => (&name[..i], &name[i + 1..]),
        _ => (name, ""),
    }
}

/// `pattern` with its tokens filled in; an unknown `{...}` stays as typed.
fn expand(pattern: &str, stem: &str, ext: &str, n: &str, date: &str, parent: &str) -> String {
    let mut out = String::with_capacity(pattern.len() + stem.len());
    let mut rest = pattern;
    while let Some(i) = rest.find('{') {
        out.push_str(&rest[..i]);
        rest = &rest[i..];
        match [
            ("{name}", stem),
            ("{ext}", ext),
            ("{n}", n),
            ("{date}", date),
            ("{parent}", parent),
        ]
        .into_iter()
        .find(|(t, _)| rest.starts_with(t))
        {
            Some((t, v)) => {
                out.push_str(v);
                rest = &rest[t.len()..];
            }
            None => {
                out.push('{');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// Every `find` in `s` replaced, comparing letters by their lowercase forms (any script) unless `match_case`.
fn replace_plain(s: &str, find: &str, with: &str, match_case: bool) -> String {
    if find.is_empty() {
        return s.to_string();
    }
    // No more replacements than take the row past its bound: the row is `TooLong` from there on.
    if match_case {
        return s.replacen(find, with, MAX_ROW / with.len().max(1) + 1);
    }
    let want: Vec<char> = find.chars().flat_map(char::to_lowercase).collect();
    let chars: Vec<char> = s.chars().collect();
    // The name in lowercase, once: character i's form is `low[at[i]..at[i + 1]]`.
    let (mut low, mut at) = (
        Vec::with_capacity(chars.len()),
        Vec::with_capacity(chars.len() + 1),
    );
    for c in &chars {
        at.push(low.len());
        low.extend(c.to_lowercase());
    }
    at.push(low.len());
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    while i < chars.len() && out.len() <= MAX_ROW {
        // A match covers whole characters: it ends where one ends.
        match at.binary_search(&(at[i] + want.len())) {
            Ok(j) if low[at[i]..at[j]] == want[..] => {
                out.push_str(with);
                i = j;
            }
            _ => {
                out.push(chars[i]);
                i += 1;
            }
        }
    }
    out
}

fn change_case(s: &str, case: Case) -> String {
    match case {
        Case::Keep => s.to_string(),
        Case::Lower => s.to_lowercase(),
        Case::Upper => s.to_uppercase(),
        Case::Title => {
            let mut in_word = false;
            let mut out = String::with_capacity(s.len());
            for c in s.chars() {
                if in_word {
                    out.extend(c.to_lowercase())
                } else {
                    out.extend(c.to_uppercase())
                }
                in_word = c.is_alphanumeric();
            }
            out
        }
    }
}

/// The regular expression of `rules`; None when find is plain text or empty; Err with why it cannot be used.
fn compile(rules: &Rules) -> Result<Option<regex_lite::Regex>, String> {
    if !rules.regex || rules.find.is_empty() {
        return Ok(None);
    }
    if rules.find.chars().count() > MAX_FIND {
        return Err(format!("> {MAX_FIND}"));
    }
    regex_lite::RegexBuilder::new(&rules.find)
        .case_insensitive(!rules.match_case)
        .size_limit(MAX_REGEX)
        .nest_limit(64)
        .build()
        .map(Some)
        .map_err(|e| e.to_string())
}

/// What is not allowed in a file name, its length aside.
fn name_problem(name: &str) -> Option<Problem> {
    if name.is_empty() {
        Some(Problem::Empty)
    } else if !crate::item::is_file_name(name) {
        Some(Problem::BadChar)
    } else if name.ends_with('.') || name.ends_with(' ') {
        Some(Problem::TrailingDotOrSpace)
    } else if crate::archive::is_device_name(name) {
        Some(Problem::Device)
    } else {
        None
    }
}

/// MAX_PATH less its terminator.
const MAX_PATH_LEN: usize = 259;

/// The new name of each of `items` under `rules`, and what stops each. `taken`: the names (lowercase) each folder
/// (lowercase path) holds now.
pub fn preview(items: &[Item], rules: &Rules, taken: &HashMap<String, HashSet<String>>) -> Preview {
    let (regex, bad_regex) = match compile(rules) {
        Ok(r) => (r, None),
        Err(e) => (None, Some(e)),
    };
    let names_ext = rules.pattern.contains("{ext}");
    let started = std::time::Instant::now();
    let mut slow = false;
    let mut rows: Vec<Row> = items
        .iter()
        .enumerate()
        .map(|(i, it)| {
            let (old, dir) = split_path(&it.path);
            slow = slow || started.elapsed() > BUDGET;
            if slow {
                return Row {
                    changed: false,
                    new: old.to_string(),
                    problem: None,
                };
            }
            let (stem, ext) = split_ext(old, it.folder);
            let n = rules.start.saturating_add((i as i64).saturating_mul(rules.step));
            let n = format!("{n:0width$}", width = rules.digits.min(32));
            let mut new = expand(&rules.pattern, stem, ext, &n, &it.date, split_path(dir).0);
            new = match &regex {
                // An expression that matches the empty text puts the replacement between every two characters:
                // past the row's bound the matches are replaced by nothing.
                Some(r) if new.len() <= MAX_ROW => {
                    let grown = std::cell::Cell::new(0);
                    r.replace_all(&new, |c: &regex_lite::Captures| {
                        let mut with = String::new();
                        if grown.get() <= MAX_ROW {
                            c.expand(&rules.replace, &mut with);
                            grown.set(grown.get() + with.len());
                        }
                        with
                    })
                    .into_owned()
                }
                None if !rules.regex && new.len() <= MAX_ROW => {
                    replace_plain(&new, &rules.find, &rules.replace, rules.match_case)
                }
                _ => new,
            };
            new = change_case(&new, rules.case);
            if !names_ext && !ext.is_empty() {
                new = format!("{new}.{ext}");
            }
            if new.len() > MAX_ROW {
                let cut = (0..=MAX_ROW).rev().find(|&n| new.is_char_boundary(n)).unwrap_or(0);
                new = new[..cut].to_string();
            }
            Row {
                changed: new != old,
                new,
                problem: None,
            }
        })
        .collect();
    // The names each folder loses to the items that change, and how many changed items take each new name.
    let mut leaving: HashMap<String, HashSet<String>> = HashMap::new();
    let mut count: HashMap<(String, String), usize> = HashMap::new();
    for (it, r) in items.iter().zip(&rows).filter(|(_, r)| r.changed) {
        let (old, dir) = split_path(&it.path);
        leaving.entry(dir.to_lowercase()).or_default().insert(old.to_lowercase());
        *count.entry((dir.to_lowercase(), r.new.to_lowercase())).or_default() += 1;
    }
    let empty = HashSet::new();
    let units = |s: &str| s.encode_utf16().count();
    for (it, r) in items.iter().zip(rows.iter_mut()).filter(|(_, r)| r.changed) {
        let dir = split_path(&it.path).1;
        let key = (dir.to_lowercase(), r.new.to_lowercase());
        let grows_past =
            units(dir) + 1 + units(&r.new) > MAX_PATH_LEN && units(&it.path) <= MAX_PATH_LEN;
        let left = leaving.get(&key.0).unwrap_or(&empty);
        // Length first: a row cut at its bound says so, whatever character it was cut at.
        r.problem = (units(&r.new) > 255 || grows_past)
            .then_some(Problem::TooLong)
            .or_else(|| name_problem(&r.new))
            .or_else(|| {
                taken
                    .get(&key.0)
                    .is_some_and(|t| t.contains(&key.1) && !left.contains(&key.1))
                    .then_some(Problem::Exists)
            })
            .or_else(|| (count.get(&key).copied().unwrap_or(0) > 1).then_some(Problem::Duplicate));
    }
    Preview {
        rows,
        bad_regex,
        slow,
    }
}

/// How the temporary names of a swap or a chain start.
pub const TEMP_PREFIX: &str = "~rexplorer-rename-";

/// Renames as (path, new file name).
pub type Renames = Vec<(String, String)>;

/// The renames of `plan` (path, new name) in two steps that never land on a name an item of the plan still holds:
/// first each item whose new name is free goes there and each other one to a free temporary name (`exists` says a path
/// is taken); then those go to their own names. (first, then), `then` naming each item by its path before `first`.
pub fn steps(plan: &[(String, String)], exists: impl Fn(&str) -> bool) -> (Renames, Renames) {
    let held: HashSet<String> = plan.iter().map(|(p, _)| p.to_lowercase()).collect();
    let targets: HashSet<String> = plan
        .iter()
        .map(|(p, n)| format!("{}\\{n}", split_path(p).1).to_lowercase())
        .collect();
    let (mut first, mut then) = (Vec::new(), Vec::new());
    let mut k = 0;
    for (p, n) in plan {
        let dir = split_path(p).1;
        let to = format!("{dir}\\{n}").to_lowercase();
        if to == p.to_lowercase() || !held.contains(&to) {
            first.push((p.clone(), n.clone()));
            continue;
        }
        let tmp = loop {
            k += 1;
            let t = format!("{TEMP_PREFIX}{k}.tmp");
            let full = format!("{dir}\\{t}");
            let low = full.to_lowercase();
            if !exists(&full) && !targets.contains(&low) && !held.contains(&low) {
                break t;
            }
        };
        first.push((p.clone(), tmp));
        then.push((p.clone(), n.clone()));
    }
    (first, then)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn items(names: &[&str]) -> Vec<Item> {
        names
            .iter()
            .map(|n| Item {
                path: format!("C:\\d\\{n}"),
                folder: !n.contains('.'),
                date: "2026-12-21".into(),
            })
            .collect()
    }

    fn taken(names: &[&str]) -> HashMap<String, HashSet<String>> {
        HashMap::from([(
            "c:\\d".to_string(),
            names.iter().map(|n| n.to_lowercase()).collect(),
        )])
    }

    fn news(p: &Preview) -> Vec<&str> {
        p.rows.iter().map(|r| r.new.as_str()).collect()
    }

    fn rules(pattern: &str) -> Rules {
        Rules {
            pattern: pattern.into(),
            ..Default::default()
        }
    }

    fn pairs(v: &[(&str, &str)]) -> Vec<(String, String)> {
        v.iter().map(|(p, n)| (format!("C:\\d\\{p}"), n.to_string())).collect()
    }

    #[test]
    fn tokens_counter_and_padding() {
        let it = items(&["a.txt", "b.jpg", "sub", "c"]);
        let r = Rules {
            pattern: "{parent}-{n}-{name}".into(),
            start: 8,
            step: 2,
            digits: 3,
            ..Default::default()
        };
        let p = preview(&it, &r, &taken(&["a.txt", "b.jpg", "sub", "c"]));
        assert_eq!(
            news(&p),
            ["d-008-a.txt", "d-010-b.jpg", "d-012-sub", "d-014-c"]
        );
        assert!(p.ok());
        // Naming {ext} takes the extension in hand; a negative step counts down.
        let r = Rules {
            pattern: "{n}.{ext}.{date}".into(),
            start: 1,
            step: -1,
            digits: 2,
            ..Default::default()
        };
        assert_eq!(
            news(&preview(&items(&["a.txt", "b.jpg"]), &r, &HashMap::new())),
            ["01.txt.2026-12-21", "00.jpg.2026-12-21"]
        );
        // Only tokens; an unknown token kept as typed; a name that starts with its only dot has no extension.
        assert_eq!(
            news(&preview(
                &items(&[".gitignore", "x.tar.gz"]),
                &rules("{n}{name}{x}"),
                &HashMap::new()
            )),
            ["1.gitignore{x}", "2x.tar{x}.gz"]
        );
    }

    #[test]
    fn unchanged_rows_are_not_renamed_and_ok_needs_a_change() {
        let p = preview(
            &items(&["a.txt", "b.txt"]),
            &Rules::default(),
            &taken(&["a.txt", "b.txt"]),
        );
        assert!(p.rows.iter().all(|r| !r.changed && r.problem.is_none()));
        assert!(!p.ok());
    }

    #[test]
    fn find_replace_plain_and_regex_with_case() {
        let it = items(&["Été photo.JPG", "été Photo.jpg"]);
        let t = taken(&["Été photo.JPG", "été Photo.jpg"]);
        let mut r = Rules {
            find: "été".into(),
            replace: "summer".into(),
            ..Default::default()
        };
        // Plain text compares any script's letters without case; the kept extension is not searched.
        assert_eq!(
            news(&preview(&it, &r, &t)),
            ["summer photo.JPG", "summer Photo.jpg"]
        );
        r.match_case = true;
        assert_eq!(
            news(&preview(&it, &r, &t)),
            ["Été photo.JPG", "summer Photo.jpg"]
        );
        let r = Rules {
            find: r"(\w+) (\w+)".into(),
            replace: "${2}_$1".into(),
            regex: true,
            ..Default::default()
        };
        assert_eq!(
            news(&preview(&items(&["ab cd.txt"]), &r, &HashMap::new())),
            ["cd_ab.txt"]
        );
        let r = Rules {
            find: "AB".into(),
            replace: "x".into(),
            regex: true,
            ..Default::default()
        };
        assert_eq!(
            news(&preview(&items(&["ab.txt"]), &r, &HashMap::new())),
            ["x.txt"]
        );
        let r = Rules {
            case: Case::Title,
            ..rules("{name} again")
        };
        assert_eq!(
            news(&preview(&items(&["élan vital-x.txt"]), &r, &HashMap::new())),
            ["Élan Vital-X Again.txt"]
        );
        let r = Rules {
            case: Case::Upper,
            ..Default::default()
        };
        assert_eq!(
            news(&preview(&items(&["straße.txt"]), &r, &HashMap::new())),
            ["STRASSE.txt"]
        );
        let r = Rules {
            case: Case::Lower,
            ..Default::default()
        };
        assert_eq!(
            news(&preview(&items(&["ÀB.TXT"]), &r, &HashMap::new())),
            ["àb.TXT"]
        );
    }

    #[test]
    fn a_bad_or_huge_regex_is_an_error_never_a_crash() {
        let it = items(&["a.txt"]);
        for find in ["(", "[z-a]", "(a{1000}){1000}", &"a".repeat(MAX_FIND + 1)] {
            let r = Rules {
                find: find.into(),
                regex: true,
                ..rules("{name}x")
            };
            let p = preview(&it, &r, &HashMap::new());
            assert!(p.bad_regex.is_some() && !p.ok(), "{find:.20}");
            assert_eq!(news(&p), ["ax.txt"]);
        }
        // A pattern that backtracks exponentially in other engines is linear here.
        let r = Rules {
            find: "(a+)+$".into(),
            replace: "x".into(),
            regex: true,
            ..Default::default()
        };
        let long = format!("{}!.txt", "a".repeat(250));
        let t = std::time::Instant::now();
        let _ = preview(&items(&[&long]), &r, &HashMap::new());
        assert!(t.elapsed().as_millis() < 500);
    }

    #[test]
    fn every_problem_is_found() {
        let it = items(&["a.txt", "b.txt"]);
        let t = taken(&["a.txt", "b.txt", "kept.txt"]);
        let one = |pattern: &str| preview(&it[..1], &rules(pattern), &t).rows[0].problem;
        assert_eq!(
            preview(&items(&["sub"]), &rules(""), &HashMap::new()).rows[0].problem,
            Some(Problem::Empty)
        );
        for bad in ["a?b", "a\\b", "a/b", "a:b", "a\u{1}b", "a|b"] {
            assert_eq!(one(bad), Some(Problem::BadChar), "{bad}");
        }
        assert_eq!(one("{name}.{ext}."), Some(Problem::TrailingDotOrSpace));
        assert_eq!(one("x.{ext} "), Some(Problem::TrailingDotOrSpace));
        for d in ["CON", "nul", "com1", "LPT9", "aux.x"] {
            assert_eq!(one(d), Some(Problem::Device), "{d}");
        }
        assert_eq!(
            one(&"n".repeat(252)),
            Some(Problem::TooLong),
            "256 units with its extension"
        );
        assert_eq!(one(&"n".repeat(250)), None, "C:\\d\\ and 254 units: 259");
        assert_eq!(one("kept"), Some(Problem::Exists));
        // Same name for two, whatever the case.
        let p = preview(&items(&["a.txt", "B.txt"]), &rules("x"), &t);
        assert_eq!(
            p.rows.iter().map(|r| r.problem).collect::<Vec<_>>(),
            [Some(Problem::Duplicate); 2]
        );
        assert!(!p.ok());
        // A name another item keeps (b.txt is unchanged here) is taken.
        let p = preview(
            &it,
            &Rules {
                find: "a".into(),
                replace: "b".into(),
                ..Default::default()
            },
            &t,
        );
        assert_eq!(p.rows[0].problem, Some(Problem::Exists));
        // A path growing past MAX_PATH; one already past it may stay there.
        let deep = Item {
            path: format!("C:\\{}\\a.txt", "d".repeat(240)),
            ..Default::default()
        };
        assert_eq!(
            preview(
                std::slice::from_ref(&deep),
                &rules("{name}{name}"),
                &HashMap::new()
            )
            .rows[0]
                .problem,
            None
        );
        assert_eq!(
            preview(
                std::slice::from_ref(&deep),
                &rules(&"x".repeat(20)),
                &HashMap::new()
            )
            .rows[0]
                .problem,
            Some(Problem::TooLong)
        );
    }

    #[test]
    fn whatever_the_preview_allows_rename_batch_takes() {
        // rename_batch renames nothing when a name fails its own checks: the preview must stop every such name first.
        let it = items(&["a.txt"]);
        for pattern in ["", "a?", "..", ".", "con", "a.", &"n".repeat(300), "x\\y", "\u{7f}"] {
            let p = preview(&it, &rules(pattern), &HashMap::new());
            let n = &p.rows[0].new;
            let fine = crate::item::is_file_name(n)
                && !crate::archive::is_device_name(n)
                && n.encode_utf16().count() <= 255;
            assert!(fine || !p.ok(), "{pattern:.10} -> {n:.10}");
        }
    }

    #[test]
    fn a_swap_a_cycle_and_a_chain_go_through_temporary_names() {
        // Numbering 2.txt and 1.txt in that order swaps them: the preview allows it, as both names are left.
        let p = preview(
            &items(&["2.txt", "1.txt"]),
            &rules("{n}"),
            &taken(&["1.txt", "2.txt"]),
        );
        assert_eq!(news(&p), ["1.txt", "2.txt"]);
        assert!(p.ok());
        // A cycle of three: every item first to a free temporary name (rename-1 is taken on disk).
        let cycle = pairs(&[("a.txt", "b.txt"), ("b.txt", "c.txt"), ("c.txt", "a.txt")]);
        let (first, then) = steps(&cycle, |p| p.ends_with("rename-1.tmp"));
        assert_eq!(
            first.iter().map(|(_, n)| n.as_str()).collect::<Vec<_>>(),
            ["~rexplorer-rename-2.tmp", "~rexplorer-rename-3.tmp", "~rexplorer-rename-4.tmp"]
        );
        assert_eq!(then, cycle);
        let (first, then) = steps(&pairs(&[("a.txt", "B.TXT"), ("b.txt", "a.txt")]), |_| false);
        assert!(first.iter().all(|(_, n)| n.starts_with("~rexplorer-rename-")) && then.len() == 2);
        // A chain with a free end: the end goes straight there.
        let chain = pairs(&[("a.txt", "b.txt"), ("b.txt", "z.txt")]);
        let (first, then) = steps(&chain, |_| false);
        assert_eq!(first[1], chain[1]);
        assert_eq!(then, [chain[0].clone()]);
        // A change of case only is no clash with itself; nor a name no item holds.
        let plain = pairs(&[("a.txt", "A.txt"), ("b.txt", "q.txt")]);
        assert_eq!(steps(&plain, |_| false), (plain.clone(), vec![]));
    }

    #[test]
    fn ten_thousand_items_in_well_under_a_second() {
        let names: Vec<String> = (0..10_000).map(|i| format!("photo {i}.jpg")).collect();
        let it: Vec<Item> = names
            .iter()
            .map(|n| Item {
                path: format!("C:\\d\\{n}"),
                folder: false,
                date: "2026-12-21".into(),
            })
            .collect();
        let t = taken(&names.iter().map(String::as_str).collect::<Vec<_>>());
        let r = Rules {
            pattern: "{date} {n}".into(),
            digits: 5,
            find: "2026".into(),
            replace: "y".into(),
            case: Case::Title,
            ..Default::default()
        };
        let at = std::time::Instant::now();
        let p = preview(&it, &r, &t);
        let plan: Vec<(String, String)> =
            it.iter().zip(&p.rows).map(|(i, r)| (i.path.clone(), r.new.clone())).collect();
        let _ = steps(&plan, |_| false);
        assert!(at.elapsed().as_millis() < 300, "{:?}", at.elapsed());
        assert!(p.ok());
        assert_eq!(p.rows[9_999].new, "Y-12-21 10000.jpg");
    }

    /// A regular expression that matches the empty text puts the replacement between every two characters: one
    /// 200-character name would become megabytes, kept per row, and a selection of thousands would take the memory.
    #[test]
    fn a_preview_row_is_bounded_whatever_is_typed() {
        let it = items(&[&format!("{}.txt", "a".repeat(200))]);
        // What a single-line edit box holds by default: 30,000 characters.
        let r = Rules {
            find: "x*".into(),
            replace: "y".repeat(30_000),
            regex: true,
            ..Default::default()
        };
        let p = preview(&it, &r, &HashMap::new());
        assert_eq!(p.rows[0].problem, Some(Problem::TooLong));
        assert!(
            p.rows[0].new.len() <= 64 * 1024,
            "one row's new name is {} bytes",
            p.rows[0].new.len()
        );
    }

    /// The size limit refuses no expression a rename is written with (letters ignore case by default, which doubles
    /// each one).
    #[test]
    fn ordinary_expressions_are_inside_the_size_limit() {
        let it = items(&["IMG_2026-12-21 (1).jpg"]);
        let long =
            "The quick brown fox jumps over the lazy dog, twice over, in one long file name, 2026";
        for find in [
            r"^(\d{4})-(\d{2})-(\d{2})[ _-]+(.+?)(?:\s*\(\d+\))?$",
            r"^(?:IMG|DSC|PXL|VID)[_-]?(\d{4})-?(\d{2})-?(\d{2})[ _T-]*(\d{2})?[.:-]?(\d{2})?.{0,60}$",
            r"[\s_.-]{1,40}(?:copy|copia|kopie|final|draft|v\d{1,3})(?:\s*\(\d{1,4}\))?",
            r"[A-Za-z0-9]{1,64}@[A-Za-z0-9.-]{1,64}",
            long,
        ] {
            let r = Rules {
                find: find.into(),
                replace: "$1".into(),
                regex: true,
                ..Default::default()
            };
            assert_eq!(preview(&it, &r, &HashMap::new()).bad_regex, None, "{find}");
        }
    }

    /// The preview runs on the window's thread at every keystroke: an expression is either refused for its compiled
    /// size or cheap enough per name.
    #[test]
    fn a_regex_inside_the_limits_keeps_the_preview_fast() {
        let names: Vec<String> = (0..200).map(|i| format!("{}{i}.txt", "a".repeat(200))).collect();
        let it = items(&names.iter().map(String::as_str).collect::<Vec<_>>());
        // The three that cost a second or more when 1 MiB was let through, then the same shape at every size: the
        // largest one still taken is the worst case.
        let sized: Vec<String> = (1..=18).map(|n| format!("(?:a?){{{}}}b", n * 50)).collect();
        for find in ["(?:a{0,40}){0,40}b", "(?:a?){900}b", "(?:(?:a|b|c|d|e|f|g|h){0,30}){0,30}z"]
            .into_iter()
            .chain(sized.iter().map(String::as_str))
        {
            let r = Rules {
                find: find.into(),
                replace: "y".into(),
                regex: true,
                ..Default::default()
            };
            let at = std::time::Instant::now();
            let p = preview(&it, &r, &HashMap::new());
            let took = at.elapsed();
            // About 70 ms for the largest one taken on an idle machine; a debug build is several times slower.
            let budget = if cfg!(debug_assertions) { 5_000 } else { 1_000 };
            assert!(
                p.bad_regex.is_some() || took.as_millis() < budget,
                "{find}: {took:?} for 200 names"
            );
        }
    }

    /// A row is cut to its bound, and the memory it keeps is cut with it: the preview holds every row until the next
    /// keystroke. Pattern and Replace are within the dialog's 255 characters.
    #[test]
    fn a_cut_row_keeps_no_more_memory_than_its_bound() {
        let it = items(&[&format!("{}.txt", "a".repeat(100))]);
        for r in [
            Rules {
                pattern: "{name}".repeat(42),
                ..Default::default()
            },
            Rules {
                find: "(.*)".into(),
                replace: "$1".repeat(127),
                regex: true,
                ..Default::default()
            },
        ] {
            let p = preview(&it, &r, &HashMap::new());
            assert_eq!(p.rows[0].problem, Some(Problem::TooLong));
            assert!(
                p.rows[0].new.capacity() <= 2 * 1024,
                "a row of {} bytes keeps {} bytes",
                p.rows[0].new.len(),
                p.rows[0].new.capacity()
            );
        }
    }

    /// The budget is for input built to be slow: 100,000 ordinary names with a plain Find (ignoring case, the default)
    /// and with an everyday expression come nowhere near it.
    #[test]
    fn a_hundred_thousand_ordinary_names_are_never_cut_short() {
        // A debug build is several times slower: the budget is the release build's.
        if cfg!(debug_assertions) {
            return;
        }
        let names: Vec<String> = (0..100_000).map(|i| format!("Holiday in the mountains with the whole family, summer 2026, camera roll, picture number {i:06}.jpg")).collect();
        let it = items(&names.iter().map(String::as_str).collect::<Vec<_>>());
        for r in [
            Rules {
                find: "holiday".into(),
                replace: "Trip".into(),
                ..Default::default()
            },
            Rules {
                find: r"^(.+?), summer (\d{4}), .*?(\d+)$".into(),
                replace: "$2 $1 $3".into(),
                regex: true,
                ..Default::default()
            },
        ] {
            let at = std::time::Instant::now();
            let p = preview(&it, &r, &HashMap::new());
            println!("{:?} for 100,000 names, find {:?}", at.elapsed(), r.find);
            assert!(!p.slow && p.ok(), "{:?} for {:?}", at.elapsed(), r.find);
        }
    }

    /// One keystroke for 10,000 selected names with the worst the dialog still accepts (Pattern and Replace 255
    /// characters, Find 1,000, a regular expression 16 KiB compiled): the preview gives up at its budget, says so and
    /// lets nothing be renamed. Without the budget the slowest of these took 59 s.
    #[test]
    fn a_keystroke_for_10000_names_is_bounded_and_a_preview_cut_short_renames_nothing() {
        let biggest = (1..=40)
            .rev()
            .map(|n| format!("(?:a?){{{}}}b", n * 50))
            .find(|f| {
                compile(&Rules {
                    find: f.clone(),
                    regex: true,
                    ..Default::default()
                })
                .is_ok()
            })
            .unwrap();
        let ascii: Vec<String> =
            (0..10_000).map(|i| format!("{}{i:05}.txt", "a".repeat(245))).collect();
        let cjk: Vec<String> =
            (0..10_000).map(|i| format!("{}{i:05}.txt", "\u{4e2d}".repeat(245))).collect();
        let name4 = "{name}{name}{name}{name}".to_string();
        let cases: Vec<(&str, &Vec<String>, Rules)> = vec![
            (
                "regex, biggest taken, rows of 1,000 characters",
                &ascii,
                Rules {
                    find: biggest.clone(),
                    replace: "y".into(),
                    regex: true,
                    pattern: name4.clone(),
                    ..Default::default()
                },
            ),
            (
                "plain, ignore case, Find 999 a + b, rows of 1,000 characters",
                &ascii,
                Rules {
                    find: format!("{}b", "a".repeat(999)),
                    replace: "y".into(),
                    pattern: name4.clone(),
                    ..Default::default()
                },
            ),
            (
                "regex (.*) with Replace of 127 $1, title case, CJK names",
                &cjk,
                Rules {
                    find: "(.*)".into(),
                    replace: "$1".repeat(127),
                    regex: true,
                    case: Case::Title,
                    ..Default::default()
                },
            ),
        ];
        let (mut worst, mut cut_short) = (0, 0);
        for (what, names, r) in cases {
            let it = items(&names.iter().map(String::as_str).collect::<Vec<_>>());
            let at = std::time::Instant::now();
            let p = preview(&it, &r, &HashMap::new());
            let took = at.elapsed().as_millis();
            assert_eq!(p.rows.len(), it.len(), "{what}");
            assert!(!p.slow || !p.ok(), "{what}");
            cut_short += usize::from(p.slow);
            worst = worst.max(took);
            assert!(
                took < BUDGET.as_millis() + 1_500,
                "{what}: {took} ms for 10,000 names"
            );
        }
        // A debug build is slow enough to cut every case short; a release build cuts the contrived ones.
        assert!(
            cut_short >= 1,
            "the slowest keystroke took {worst} ms and none was cut short"
        );
    }
}

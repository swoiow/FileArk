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
    let mut held: HashMap<String, usize> = HashMap::new();
    for (path, _) in plan {
        *held.entry(path.to_lowercase()).or_default() += 1;
    }
    let targets: HashSet<String> = plan
        .iter()
        .map(|(p, n)| format!("{}\\{n}", split_path(p).1).to_lowercase())
        .collect();
    let (mut first, mut then) = (Vec::new(), Vec::new());
    let mut k = 0;
    for (p, n) in plan {
        let dir = split_path(p).1;
        let to = format!("{dir}\\{n}").to_lowercase();
        // A case-only target is the source itself only if no other
        // selected source folds to that spelling. Case-sensitive folders
        // can contain both A and a: move both through distinct temps.
        if (to == p.to_lowercase() && held.get(&to) == Some(&1)) || !held.contains_key(&to) {
            first.push((p.clone(), n.clone()));
            continue;
        }
        let tmp = loop {
            k += 1;
            let t = format!("{TEMP_PREFIX}{k}.tmp");
            let full = format!("{dir}\\{t}");
            let low = full.to_lowercase();
            if !exists(&full) && !targets.contains(&low) && !held.contains_key(&low) {
                break t;
            }
        };
        first.push((p.clone(), tmp));
        then.push((p.clone(), n.clone()));
    }
    (first, then)
}

#[cfg(test)]
#[path = "rename_tests.rs"]
mod tests;

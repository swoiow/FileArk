//! The search box's syntax, as Explorer's: plain words (all must be in the name, `*` and `?` stand for any text and
//! one character) plus the filters `kind:`, `date:`, `size:`, `ext:`, `name:` and `content:`, with their Spanish
//! names (`tipo:`, `fecha:`, `tamaño:`, `nombre:`, `contenido:`) and values, joined by `OR`, `AND` and `NOT` (or a
//! leading `-`). A token that is not a filter, or a filter with a value it does not know, is a plain word (so it
//! matches nothing, as in Explorer). rexplorer's own `tag:` (`etiqueta:`) asks for items carrying a tag (`tag:` alone:
//! any tag), from the tags the window hands the query (`with_tags`); Explorer has no tags for every file.
use std::path::Path;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use windows::Win32::Foundation::FILETIME;
use windows::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime};

use crate::tags::Tagged;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Folder,
    Picture,
    Document,
    Music,
    Video,
}

/// One condition. Text is lowercase and may hold `*` and `?`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Test {
    /// A plain word: in the name (all of it, with a wildcard), or in the contents too when the query is `deep`.
    Word(String),
    Name(String),
    Content(String),
    Kind(Kind),
    /// Local days since 1970-01-01 the item was modified on, `[from, to)`.
    Date(i64, i64),
    /// Bytes, `[min, max)`; files only.
    Size(u64, u64),
    /// Lowercase extensions without the dot; any of them.
    Ext(Vec<String>),
    /// A tag (lowercase, may hold `*` and `?`) the item carries; empty: any tag.
    Tag(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Term {
    pub not: bool,
    pub test: Test,
}

/// Every group must match; a group matches when any of its terms does.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Query {
    pub groups: Vec<Vec<Term>>,
    /// Plain words also look in file contents, read from disk (Folder options > Search).
    deep: bool,
    /// The items' tags `Test::Tag` looks in.
    tagged: Arc<Tagged>,
}

impl Test {
    /// How dear the test is to ask, so cheap groups are tried first. A positive word may read contents when `deep`.
    fn cost(&self, not: bool, deep: bool) -> u8 {
        match self {
            Test::Word(w) if deep && !not && !has_wildcard(w) => 3,
            Test::Word(_) | Test::Name(_) | Test::Tag(_) => 0,
            Test::Kind(_) | Test::Ext(_) => 1,
            Test::Date(..) | Test::Size(..) => 2,
            Test::Content(_) => 3,
        }
    }
}

/// A fact about an item, asked for once, when a term first needs it.
struct Cached<T, F>(Option<T>, F);

impl<T, F: FnMut() -> T> Cached<T, F> {
    fn get(&mut self) -> &T {
        self.0.get_or_insert_with(&mut self.1)
    }
}

pub fn has_wildcard(text: &str) -> bool {
    text.contains(['*', '?'])
}

/// `text` (lowercase) against a lowercase name: contained, or with a wildcard the whole name.
fn name_has(text: &str, name: &str) -> bool {
    if has_wildcard(text) {
        wild(text, name)
    } else {
        name.contains(text)
    }
}

const PICTURE: &[&str] = &[
    "png", "jpg", "jpeg", "gif", "bmp", "webp", "ico", "tif", "tiff", "heic", "heif", "avif",
    "jxl", "svg", "raw", "dng", "cr2", "nef", "arw",
];
const DOCUMENT: &[&str] = &[
    "txt", "rtf", "doc", "docx", "docm", "odt", "pdf", "xps", "md", "csv", "xls", "xlsx", "xlsm",
    "ods", "ppt", "pptx", "odp", "epub", "one",
];
const MUSIC: &[&str] = &[
    "mp3", "wav", "flac", "aac", "m4a", "ogg", "oga", "opus", "wma", "aif", "aiff", "mid", "midi",
];
const VIDEO: &[&str] = &[
    "mp4", "m4v", "mkv", "avi", "mov", "wmv", "webm", "mpg", "mpeg", "flv", "3gp", "ts", "mts",
    "m2ts",
];

fn kind_of(value: &str) -> Option<Kind> {
    Some(match value {
        "folder" | "folders" | "carpeta" | "carpetas" => Kind::Folder,
        "picture" | "pictures" | "pic" | "image" | "images" | "photo" | "photos" | "imagen"
        | "imagenes" | "imágenes" | "foto" | "fotos" => Kind::Picture,
        "document" | "documents" | "doc" | "docs" | "documento" | "documentos" => Kind::Document,
        "music" | "song" | "songs" | "audio" | "música" | "musica" | "canción" | "cancion"
        | "canciones" => Kind::Music,
        "video" | "videos" | "movie" | "movies" | "vídeo" | "vídeos" | "película" | "pelicula"
        | "películas" | "peliculas" => Kind::Video,
        _ => return None,
    })
}

/// Explorer's size names (Windows 10 and 11 boundaries).
fn size_name(value: &str) -> Option<(u64, u64)> {
    const K: u64 = 1024;
    Some(match value {
        "empty" | "vacío" | "vacio" => (0, 1),
        "tiny" | "diminuto" => (1, 16 * K + 1),
        "small" | "pequeño" | "pequeno" => (16 * K + 1, K * K + 1),
        "medium" | "mediano" => (K * K + 1, 128 * K * K + 1),
        "large" | "grande" => (128 * K * K + 1, K * K * K + 1),
        "huge" | "enorme" => (K * K * K + 1, 4 * K * K * K + 1),
        "gigantic" | "gigantesco" => (4 * K * K * K + 1, u64::MAX),
        _ => return None,
    })
}

/// `10MB`, `1.5 GB` (one token), `500` bytes: the value and its unit's size (1024-based).
fn size_literal(value: &str) -> Option<(u64, u64)> {
    let split = value
        .find(|c: char| !(c.is_ascii_digit() || c == '.' || c == ','))
        .unwrap_or(value.len());
    let number: f64 = value[..split].replace(',', ".").parse().ok()?;
    let unit = match value[split..].trim() {
        "" | "b" => 1u64,
        "k" | "kb" => 1 << 10,
        "m" | "mb" => 1 << 20,
        "g" | "gb" => 1 << 30,
        "t" | "tb" => 1 << 40,
        _ => return None,
    };
    (number >= 0.0).then_some(((number * unit as f64) as u64, unit))
}

/// A size value as a byte interval: a name, or a literal as shown rounded down to its unit (`10MB` is 10 to 11 MB).
fn size_value(value: &str) -> Option<(u64, u64)> {
    size_name(value).or_else(|| size_literal(value).map(|(v, unit)| (v, v.saturating_add(unit))))
}

/// Days since 1970-01-01 of a civil date (Howard Hinnant's days_from_civil).
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    era * 146097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719468
}

/// (year, month, day) of a day count since 1970-01-01.
pub fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719468;
    let era = z.div_euclid(146097);
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + i64::from(m <= 2), m, d)
}

fn month_start(y: i64, m: i64) -> i64 {
    days_from_civil(y + (m - 1).div_euclid(12), (m - 1).rem_euclid(12) + 1, 1)
}

/// A date value as a day interval. `today` in local days; `week_start` 0 = Monday .. 6 = Sunday.
fn date_value(value: &str, today: i64, week_start: i64) -> Option<(i64, i64)> {
    let (y, m, _) = civil_from_days(today);
    let monday_based = (today + 3).rem_euclid(7);
    let week = today - (monday_based - week_start).rem_euclid(7);
    Some(match value {
        "today" | "hoy" => (today, today + 1),
        "yesterday" | "ayer" => (today - 1, today),
        "this week" | "esta semana" => (week, week + 7),
        "last week" | "la semana pasada" | "semana pasada" => (week - 7, week),
        "this month" | "este mes" => (month_start(y, m), month_start(y, m + 1)),
        "last month" | "el mes pasado" | "mes pasado" => (month_start(y, m - 1), month_start(y, m)),
        "this year" | "este año" | "este ano" => (month_start(y, 1), month_start(y + 1, 1)),
        "last year" | "el año pasado" | "año pasado" | "el ano pasado" | "ano pasado" => {
            (month_start(y - 1, 1), month_start(y, 1))
        }
        _ => {
            let parts: Vec<i64> =
                value.split(['-', '/', '.']).map(|p| p.parse().ok()).collect::<Option<_>>()?;
            match parts[..] {
                [y] if (1601..=9999).contains(&y) => (month_start(y, 1), month_start(y + 1, 1)),
                [y, m] if (1601..=9999).contains(&y) && (1..=12).contains(&m) => {
                    (month_start(y, m), month_start(y, m + 1))
                }
                [y, m, d]
                    if (1601..=9999).contains(&y)
                        && (1..=12).contains(&m)
                        && (1..=31).contains(&d) =>
                {
                    let day = days_from_civil(y, m, d);
                    (day, day + 1)
                }
                _ => return None,
            }
        }
    })
}

/// `>x`, `>=x`, `<x`, `<=x`, `a..b` or a bare value, over the interval `parse` gives a value; `unbounded` is the
/// interval's open end on each side.
fn compare<T: Copy>(
    raw: &str,
    parse: impl Fn(&str) -> Option<(T, T)>,
    unbounded: (T, T),
) -> Option<(T, T)> {
    if let Some(v) = raw.strip_prefix(">=") {
        parse(v).map(|(lo, _)| (lo, unbounded.1))
    } else if let Some(v) = raw.strip_prefix("<=") {
        parse(v).map(|(_, hi)| (unbounded.0, hi))
    } else if let Some(v) = raw.strip_prefix('>') {
        parse(v).map(|(_, hi)| (hi, unbounded.1))
    } else if let Some(v) = raw.strip_prefix('<') {
        parse(v).map(|(lo, _)| (unbounded.0, lo))
    } else if let Some((a, b)) = raw.split_once("..") {
        Some((parse(a)?.0, parse(b)?.1))
    } else {
        parse(raw)
    }
}

/// Words split at spaces outside double quotes; the quotes go. A word that started with a quote is flagged: operators
/// and a leading `-` do not count in it.
fn tokens(text: &str) -> Vec<(String, bool)> {
    token_spans(text).into_iter().map(|(_, _, word, lead)| (word, lead)).collect()
}

/// `tokens`, each with where it sits in `text` (byte offsets, its quotes included).
fn token_spans(text: &str) -> Vec<(usize, usize, String, bool)> {
    let (mut out, mut cur, mut quoted, mut lead, mut start) =
        (Vec::new(), String::new(), false, false, None);
    for (at, c) in text.char_indices() {
        if c.is_whitespace() && !quoted {
            if let (false, Some(s)) = (cur.is_empty(), start) {
                out.push((s, at, std::mem::take(&mut cur), lead));
            }
            (lead, start) = (false, None);
            continue;
        }
        start.get_or_insert(at);
        if c == '"' {
            lead |= cur.is_empty() && !quoted;
            quoted = !quoted;
        } else {
            cur.push(c);
        }
    }
    if let (false, Some(s)) = (cur.is_empty(), start) {
        out.push((s, text.len(), cur, lead));
    }
    out
}

/// The filters the search options menu sets: one family at a time, whatever its key is spelled (`kind:` or `tipo:`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Family {
    Kind,
    Date,
    Size,
}

impl Family {
    /// The key written into the box.
    pub fn key(self) -> &'static str {
        match self {
            Family::Kind => "kind",
            Family::Date => "date",
            Family::Size => "size",
        }
    }

    fn has_key(self, key: &str) -> bool {
        match self {
            Family::Kind => matches!(key, "kind" | "tipo" | "clase"),
            Family::Date => matches!(
                key,
                "date" | "datemodified" | "modified" | "fecha" | "fechamodificación" | "modificado"
            ),
            Family::Size => matches!(key, "size" | "tamaño" | "tamano"),
        }
    }
}

/// Where each filter of `family` that stands as it is (not negated, not quoted, a value `filter` knows) sits in
/// `text`: its byte range, a date's following words (`date:last week`) included.
fn family_spans(text: &str, family: Family) -> Vec<(usize, usize)> {
    let toks = token_spans(text);
    let plain: Vec<(String, bool)> = toks.iter().map(|t| (t.2.clone(), t.3)).collect();
    let (mut out, mut i) = (Vec::new(), 0);
    while i < toks.len() {
        let (start, _, word, quoted) = &toks[i];
        i += 1;
        let lower = word.to_lowercase();
        let Some((key, value)) = lower
            .split_once(':')
            .filter(|(k, v)| !quoted && !v.is_empty() && family.has_key(k))
        else {
            continue;
        };
        let first = i;
        if filter(key, value, &plain, &mut i, 0, 0).is_some() {
            out.push((*start, toks[i - 1].1));
        } else {
            i = first;
        }
    }
    out
}

/// `text` with every filter of `family` replaced by `family:value` at the end.
pub fn with_filter(text: &str, family: Family, value: &str) -> String {
    let rest = without_filter(text, family);
    if rest.is_empty() {
        format!("{}:{value}", family.key())
    } else {
        format!("{rest} {}:{value}", family.key())
    }
}

/// `text` without the filters of `family`, the rest left as typed.
pub fn without_filter(text: &str, family: Family) -> String {
    let (mut pieces, mut at) = (Vec::new(), 0);
    for (from, to) in family_spans(text, family) {
        pieces.push(&text[at..from]);
        at = to;
    }
    pieces.push(&text[at..]);
    // What stood between two removed filters is kept as typed; the gap a filter leaves becomes one space.
    pieces
        .iter()
        .map(|p| p.trim())
        .filter(|p| !p.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// Whether the first filter of `family` in `text` means the same as `family:value` (so `tipo:imagen` is `kind:picture`).
pub fn has_filter(text: &str, family: Family, value: &str) -> bool {
    let Some(&(from, to)) = family_spans(text, family).first() else {
        return false;
    };
    let test = |t: &str| {
        Query::parse_at(t, 0, 0)
            .groups
            .first()
            .and_then(|g| g.first().map(|t| t.test.clone()))
    };
    let wanted = test(&format!("{}:{value}", family.key()));
    wanted.is_some() && test(&text[from..to]) == wanted
}

/// `*` and `?` wildcards against the whole of `name`, both lowercase.
fn wild(pattern: &str, name: &str) -> bool {
    let (p, n): (Vec<char>, Vec<char>) = (pattern.chars().collect(), name.chars().collect());
    // Greedy match with one point to go back to (the last `*`): linear in practice, never exponential.
    let (mut pi, mut ni, mut star, mut mark) = (0, 0, None, 0);
    while ni < n.len() {
        if p.get(pi) == Some(&'*') {
            (star, mark) = (Some(pi), ni);
            pi += 1;
        } else if p.get(pi).is_some_and(|&c| c == '?' || c == n[ni]) {
            (pi, ni) = (pi + 1, ni + 1);
        } else if let Some(s) = star {
            (pi, mark) = (s + 1, mark + 1);
            ni = mark;
        } else {
            return false;
        }
    }
    p[pi..].iter().all(|&c| c == '*')
}

/// `*` and `?` wildcard match of a whole name, ignoring case.
pub fn glob(pattern: &str, name: &str) -> bool {
    wild(&pattern.to_lowercase(), &name.to_lowercase())
}

/// Any text as a search box entry, against several dates: neither parsing nor matching panics.
#[cfg(any(test, fuzzing))]
pub fn fuzz_check(text: &str) {
    for (today, week_start) in [(0, 0), (20_000, 6), (-800_000, 3), (2_000_000, 1)] {
        let q = Query::parse_at(text, today, week_start);
        let _ = q.name_verdict(text);
        let _ = q.matches(
            text,
            text,
            || false,
            || Some(u64::MAX),
            || Some(today),
            || Some(text.to_string()),
        );
        let _ = q.matches(text, text, || true, || Some(0), || Some(i64::MIN), || None);
        let q = q.with_deep(true);
        let _ = q.matches(
            text,
            "",
            || false,
            || None,
            || None,
            || Some(text.to_lowercase()),
        );
    }
}

/// Words that start a date phrase of up to three words (`last week`, `la semana pasada`).
const PHRASE_START: &[&str] =
    &["this", "last", "esta", "este", "la", "el", "semana", "mes", "año", "ano"];

impl Query {
    /// Parses `text` against the local date and the user's first day of the week.
    pub fn parse(text: &str) -> Query {
        Query::parse_at(
            text,
            local_day(filetime(SystemTime::now())).unwrap_or(0),
            week_start(),
        )
    }

    /// `today`: local days since 1970-01-01; `week_start`: 0 = Monday .. 6 = Sunday.
    pub fn parse_at(text: &str, today: i64, week_start: i64) -> Query {
        let toks = tokens(text);
        let is = |j: usize, op: &str| toks.get(j).is_some_and(|(t, quoted)| !quoted && t == op);
        // What an operator at `j - 1` has to act on: a token after it that is not itself `OR` or `AND`.
        let operand = |j: usize| j < toks.len() && !is(j, "OR") && !is(j, "AND");
        let mut groups: Vec<Vec<Term>> = Vec::new();
        let (mut not, mut or) = (false, false);
        let mut i = 0;
        while i < toks.len() {
            let quoted = toks[i].1;
            let mut text = toks[i].0.to_lowercase();
            i += 1;
            if !groups.is_empty() && operand(i) && is(i - 1, "OR") {
                or = true;
                continue;
            }
            if !groups.is_empty() && operand(i) && is(i - 1, "AND") {
                continue;
            }
            if operand(i) && is(i - 1, "NOT") {
                not = !not;
                continue;
            }
            let mut neg = std::mem::take(&mut not);
            if !quoted
                && let Some(rest) =
                    text.strip_prefix('-').filter(|r| !r.is_empty() && !r.starts_with('-'))
            {
                neg = !neg;
                text = rest.to_string();
            }
            let test = text
                .split_once(':')
                .filter(|(k, v)| !v.is_empty() || is_tag_key(k))
                .and_then(|(key, value)| filter(key, value, &toks, &mut i, today, week_start))
                .unwrap_or(Test::Word(text));
            let term = Term { not: neg, test };
            if std::mem::take(&mut or)
                && let Some(g) = groups.last_mut()
            {
                g.push(term);
                continue;
            }
            // Several `ext:` stay one "any of them" test, unless an OR follows (`ext:a ext:b OR x` is a AND (b OR x)).
            let or_next = is(i, "OR") && operand(i + 1);
            if !term.not
                && !or_next
                && let Test::Ext(new) = &term.test
                && let Some(Test::Ext(old)) =
                    groups.iter_mut().find_map(|g| match g.as_mut_slice() {
                        [
                            Term {
                                not: false,
                                test: t @ Test::Ext(_),
                            },
                        ] => Some(t),
                        _ => None,
                    })
            {
                old.extend(new.iter().cloned());
                continue;
            }
            groups.push(vec![term]);
        }
        // Cheap groups first, so the contents of a file are read only for names that already fit.
        Query {
            groups,
            deep: false,
            tagged: Arc::default(),
        }
        .with_deep(false)
    }

    /// The query with the items' tags its `tag:` terms look in.
    pub fn with_tags(mut self, tagged: Tagged) -> Query {
        self.tagged = Arc::new(tagged);
        self
    }

    /// A query of `groups` only, with this one's tags (contents not looked in).
    pub fn with_groups(&self, groups: Vec<Vec<Term>>) -> Query {
        Query {
            groups,
            deep: false,
            tagged: self.tagged.clone(),
        }
    }

    /// The query with plain words looking in contents too (or not), its groups ordered again: a group that may read
    /// a file goes after the ones a name, extension, size or date can settle.
    pub fn with_deep(mut self, deep: bool) -> Query {
        self.deep = deep;
        self.groups.sort_by_key(|g| g.iter().map(|t| t.test.cost(t.not, deep)).max());
        self
    }

    /// Nothing to search for.
    pub fn is_empty(&self) -> bool {
        self.groups.is_empty()
    }

    fn terms(&self) -> impl Iterator<Item = &Term> {
        self.groups.iter().flatten()
    }

    /// Whether a filter needs more than the name (the file's kind, size or date).
    pub fn needs_meta(&self) -> bool {
        self.terms().any(|t| {
            matches!(
                t.test,
                Test::Kind(_) | Test::Date(..) | Test::Size(..) | Test::Ext(_)
            )
        })
    }

    /// Whether a `content:` term is in the query, negated or not.
    pub fn has_content(&self) -> bool {
        self.terms().any(|t| matches!(t.test, Test::Content(_)))
    }

    /// Whether answering may read file contents: a `content:` term, or plain words when `deep`.
    pub fn reads_contents(&self) -> bool {
        self.has_content()
            || self.deep
                && self
                    .terms()
                    .any(|t| matches!(&t.test, Test::Word(w) if !t.not && !has_wildcard(w)))
    }

    /// What the name alone says: Some(answer) when it decides, None when something else (a filter, the contents) is
    /// needed. For scans of names that read the rest from disk only for the undecided.
    pub fn name_verdict(&self, name: &str) -> Option<bool> {
        let name = name.to_lowercase();
        let mut undecided = false;
        for group in &self.groups {
            let (mut yes, mut unknown) = (false, false);
            for t in group {
                match &t.test {
                    Test::Word(w) | Test::Name(w) => {
                        let has = name_has(w, &name);
                        // A positive word that is not in the name may still be in the contents.
                        if self.deep
                            && matches!(t.test, Test::Word(_))
                            && !t.not
                            && !has
                            && !has_wildcard(w)
                        {
                            unknown = true;
                        } else {
                            yes |= has != t.not;
                        }
                    }
                    _ => unknown = true,
                }
            }
            if !yes {
                if !unknown {
                    return Some(false);
                }
                undecided = true;
            }
        }
        (!undecided).then_some(true)
    }

    /// `matches` for an item whose file name is known.
    pub fn matches(
        &self,
        display: &str,
        file: &str,
        is_folder: impl FnMut() -> bool,
        size: impl FnMut() -> Option<u64>,
        modified_day: impl FnMut() -> Option<i64>,
        contents: impl FnMut() -> Option<String>,
    ) -> bool {
        self.matches_lazy(
            display,
            || file.to_string(),
            || file.to_string(),
            is_folder,
            size,
            modified_day,
            contents,
        )
    }

    /// Whether the item answers every group. `display` is its name as shown (the extension may be hidden), `file` its
    /// file name, which costs the shell a second call: it is asked for only when the display name did not settle a
    /// term that can reach an extension (a dot or a wildcard in it, or a filter on the extension). A term fits when
    /// either name fits. The facts beyond the names are asked for once, and only when a term needs them: `contents`
    /// is its text, lowercase; `path` its full path, asked for only by a `tag:` term.
    #[allow(clippy::too_many_arguments)] // each fact is asked for lazily, only when a term needs it
    pub fn matches_lazy(
        &self,
        display: &str,
        file: impl FnMut() -> String,
        path: impl FnMut() -> String,
        is_folder: impl FnMut() -> bool,
        size: impl FnMut() -> Option<u64>,
        modified_day: impl FnMut() -> Option<i64>,
        contents: impl FnMut() -> Option<String>,
    ) -> bool {
        let display = display.to_lowercase();
        let mut file = Cached(None, {
            let mut file = file;
            move || {
                let f = file();
                let ext = Path::new(&f)
                    .extension()
                    .map(|e| e.to_string_lossy().to_lowercase())
                    .unwrap_or_default();
                (f.to_lowercase(), ext)
            }
        });
        let (mut folder, mut size, mut day, mut text) = (
            Cached(None, is_folder),
            Cached(None, size),
            Cached(None, modified_day),
            Cached(None, contents),
        );
        let mut tags = Cached(None, {
            let mut path = path;
            move || self.tagged.0.get(&crate::tags::key(&path())).cloned().unwrap_or_default()
        });
        self.groups.iter().all(|group| {
            group.iter().any(|t| {
                let found = match &t.test {
                    // A negated word never looks past the name.
                    Test::Word(w) => {
                        in_name(w, &display, &mut file)
                            || self.deep
                                && !t.not
                                && !has_wildcard(w)
                                && text.get().as_ref().is_some_and(|c| c.contains(w.as_str()))
                    }
                    Test::Name(w) => in_name(w, &display, &mut file),
                    Test::Content(w) => text.get().as_ref().is_some_and(|c| c.contains(w.as_str())),
                    Test::Kind(k) => kind_fits(*k, &file.get().1, *folder.get()),
                    Test::Date(from, to) => day.get().is_some_and(|d| (*from..*to).contains(&d)),
                    Test::Size(lo, hi) => {
                        !*folder.get() && size.get().is_some_and(|s| (*lo..*hi).contains(&s))
                    }
                    Test::Ext(list) => !*folder.get() && list.contains(&file.get().1),
                    Test::Tag(t) => tags
                        .get()
                        .iter()
                        .any(|x| t.is_empty() || if has_wildcard(t) { wild(t, x) } else { x == t }),
                };
                found != t.not
            })
        })
    }

    /// The query for a file system path, its metadata and contents read from disk only when a term needs them.
    pub fn path_matches(&self, path: &Path) -> bool {
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let md = self.needs_meta().then(|| std::fs::metadata(path).ok());
        if md.as_ref().is_some_and(|m| m.is_none()) {
            return false;
        }
        let md = md.flatten();
        self.matches_lazy(
            &name,
            || name.clone(),
            || path.display().to_string(),
            || md.as_ref().is_some_and(|m| m.is_dir()),
            || md.as_ref().map(|m| m.len()),
            || md.as_ref().and_then(|m| m.modified().ok()).and_then(|t| local_day(filetime(t))),
            || crate::search::read_text(path),
        )
    }
}

/// A search entry's `key:value`, as a test; None when the key or the value is not one (a plain word then). A date can
/// take the next words of the entry (`date:last week`): `i` moves past them.
fn filter(
    key: &str,
    value: &str,
    toks: &[(String, bool)],
    i: &mut usize,
    today: i64,
    week_start: i64,
) -> Option<Test> {
    match key {
        "kind" | "tipo" | "clase" => kind_of(value).map(Test::Kind),
        "ext" | "extension" | "extensión" | "fileext" => {
            let exts: Vec<String> = value
                .split([';', ','])
                .map(|e| e.trim_start_matches(['.', '*']).to_string())
                .filter(|e| !e.is_empty())
                .collect();
            (!exts.is_empty()).then_some(Test::Ext(exts))
        }
        "size" | "tamaño" | "tamano" => {
            // Compared, a literal is exact (`>10MB` is over 10 MB); alone it is rounded (`size_value`).
            let point = |v: &str| {
                size_name(v).or_else(|| size_literal(v).map(|(v, _)| (v, v.saturating_add(1))))
            };
            let r = if value.starts_with(['<', '>']) || value.contains("..") {
                compare(value, point, (0, u64::MAX))
            } else {
                size_value(value)
            };
            r.map(|(lo, hi)| Test::Size(lo, hi))
        }
        "date" | "datemodified" | "modified" | "fecha" | "fechamodificación" | "modificado" => {
            let bare = value.trim_start_matches(['>', '<', '=']);
            // The longest phrase the next words complete: `date:last week`.
            let mut found = None;
            if PHRASE_START.contains(&bare) {
                for take in (1..=2).rev() {
                    if *i + take <= toks.len() {
                        let words: Vec<String> =
                            toks[*i..*i + take].iter().map(|(t, _)| t.to_lowercase()).collect();
                        let phrase = format!("{value} {}", words.join(" "));
                        if let Some(r) = compare(
                            &phrase,
                            |v| date_value(v, today, week_start),
                            (i64::MIN, i64::MAX),
                        ) {
                            found = Some(r);
                            *i += take;
                            break;
                        }
                    }
                }
            }
            found
                .or_else(|| {
                    compare(
                        value,
                        |v| date_value(v, today, week_start),
                        (i64::MIN, i64::MAX),
                    )
                })
                .map(|(from, to)| Test::Date(from, to))
        }
        "name" | "filename" | "nombre" => Some(Test::Name(value.to_string())),
        k if is_tag_key(k) => Some(Test::Tag(value.trim().to_string())),
        "content" | "contents" | "contenido" => {
            // The wildcards of a contents search are the index's own: a phrase, its last word a prefix.
            let phrase = value.trim_matches(['*', '?']).replace(['*', '?'], " ");
            phrase.chars().any(char::is_alphanumeric).then_some(Test::Content(phrase))
        }
        _ => None,
    }
}

fn is_tag_key(key: &str) -> bool {
    matches!(key, "tag" | "tags" | "etiqueta" | "etiquetas")
}

/// `text` in the display name, or, when it can reach an extension the display name hides, in the file name.
fn in_name<F: FnMut() -> (String, String)>(
    text: &str,
    display: &str,
    file: &mut Cached<(String, String), F>,
) -> bool {
    name_has(text, display)
        || (text.contains('.') || has_wildcard(text)) && name_has(text, &file.get().0)
}

fn kind_fits(kind: Kind, ext: &str, is_folder: bool) -> bool {
    let ext_in = |list: &[&str]| !is_folder && list.contains(&ext);
    match kind {
        Kind::Folder => is_folder,
        Kind::Picture => ext_in(PICTURE),
        Kind::Document => ext_in(DOCUMENT),
        Kind::Music => ext_in(MUSIC),
        Kind::Video => ext_in(VIDEO),
    }
}

/// A `SystemTime` as a FILETIME (100 ns since 1601, UTC).
pub fn filetime(t: SystemTime) -> FILETIME {
    let ticks = match t.duration_since(UNIX_EPOCH) {
        Ok(d) => 116_444_736_000_000_000u64.saturating_add((d.as_nanos() / 100) as u64),
        Err(e) => 116_444_736_000_000_000u64.saturating_sub((e.duration().as_nanos() / 100) as u64),
    };
    FILETIME {
        dwLowDateTime: ticks as u32,
        dwHighDateTime: (ticks >> 32) as u32,
    }
}

/// The local calendar day (days since 1970-01-01) of a UTC FILETIME, with that date's daylight saving rule.
pub fn local_day(ft: FILETIME) -> Option<i64> {
    unsafe {
        let mut utc = Default::default();
        FileTimeToSystemTime(&ft, &mut utc).ok()?;
        let mut local = Default::default();
        SystemTimeToTzSpecificLocalTime(None, &utc, &mut local).ok()?;
        Some(days_from_civil(
            local.wYear as i64,
            local.wMonth as i64,
            local.wDay as i64,
        ))
    }
}

/// The user's first day of the week (Region settings), 0 = Monday .. 6 = Sunday; Monday when unset.
fn week_start() -> i64 {
    use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_SZ, RegGetValueW};
    use windows::core::w;
    let mut buf = [0u16; 8];
    let mut len = std::mem::size_of_val(&buf) as u32;
    let read = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!(r"Control Panel\International"),
            w!("iFirstDayOfWeek"),
            RRF_RT_REG_SZ,
            None,
            Some(buf.as_mut_ptr().cast()),
            Some(&mut len),
        )
    };
    let text = String::from_utf16_lossy(&buf[..buf.iter().position(|&c| c == 0).unwrap_or(0)]);
    read.ok()
        .ok()
        .and_then(|()| text.trim().parse().ok())
        .filter(|d| (0..7).contains(d))
        .unwrap_or(0)
}

#[cfg(test)]
#[path = "query_tests.rs"]
mod tests;

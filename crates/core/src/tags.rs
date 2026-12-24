//! Tags (short labels) and a note (free text) on file system items, kept in filebox's own `tags.txt` in the profile
//! folder, never in the files. Pure logic: the file's format, its limits (the file is untrusted input), the changes and
//! how they replay over what another window wrote meanwhile. The window side is crates\app\src\tags.rs.
//!
//! The file: a `format=` line, then one item per line, tab-separated, the path last (a path holds anything but a tab or
//! a line break): `stamp tags note color path` (format 1 had no color). `stamp` is when the item last changed (seconds since 1970; the oldest go first
//! past the cap), `tags` are comma-separated, and the note has `\\`, `\n` and `\t` escaped.

use std::collections::HashMap;
use std::fmt;

/// This build's format of tags.txt. A file of a newer one is left alone and the feature is read only.
pub const FORMAT: u32 = 2;
pub const MAX_TAG_CHARS: usize = 32;
pub const MAX_TAGS: usize = 16;
pub const MAX_NOTE_CHARS: usize = 2_000;
pub const MAX_ITEMS: usize = 20_000;
/// Shared read/write budget for this optional UI metadata store.
pub const MAX_STORE_BYTES: usize = 32 * 1024 * 1024;
/// Windows' longest path, in UTF-16 units (a char is never fewer).
const MAX_PATH_CHARS: usize = 32_767;
/// A line longer than every valid one can be (a 2,000-char note of 4-byte chars, all escaped: 16,000 bytes; a long path
/// in 3-byte chars: 98,301) is skipped before it is looked at.
const MAX_LINE: usize = 128 * 1024;

/// Filebox-owned color label, independent of searchable text tags.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ColorLabel {
    Red,
    Orange,
    Yellow,
    Green,
    Blue,
    Purple,
    Gray,
}

impl ColorLabel {
    pub const ALL: [Self; 7] = [
        Self::Red,
        Self::Orange,
        Self::Yellow,
        Self::Green,
        Self::Blue,
        Self::Purple,
        Self::Gray,
    ];

    pub fn key(self) -> &'static str {
        match self {
            Self::Red => "red",
            Self::Orange => "orange",
            Self::Yellow => "yellow",
            Self::Green => "green",
            Self::Blue => "blue",
            Self::Purple => "purple",
            Self::Gray => "gray",
        }
    }

    fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|c| c.key() == key)
    }
}

/// One item's tags and note.
#[derive(Clone, PartialEq, Eq, Default)]
pub struct Entry {
    /// The path as it was given (its case kept); the map's key is its lowercase form.
    pub path: String,
    pub tags: Vec<String>,
    pub note: String,
    pub color: Option<ColorLabel>,
    pub stamp: u64,
}

// A note is the person's private text: it never goes into a log or a crash report through `{:?}`.
impl fmt::Debug for Entry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Entry")
            .field("path", &self.path)
            .field("tags", &self.tags)
            .field("color", &self.color)
            .field("note_chars", &self.note.chars().count())
            .field("stamp", &self.stamp)
            .finish()
    }
}

/// One change to the store. Changes are kept until written, and replayed over the file read again just before the write,
/// so what another window wrote meanwhile stays.
#[derive(Clone, PartialEq, Eq)]
pub enum Change {
    /// The item's text tags and note become these; its color is untouched.
    Set {
        path: String,
        tags: Vec<String>,
        note: String,
    },
    /// Changes only the color, never text tags or notes.
    SetColor {
        path: String,
        color: Option<ColorLabel>,
    },
    /// An item was renamed or moved: its entry, and those of everything below it, follow.
    Move { from: String, to: String },
}

impl fmt::Debug for Change {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Change::Set { path, tags, note } => write!(
                f,
                "Set({path:?}, {tags:?}, {} note chars)",
                note.chars().count()
            ),
            Change::SetColor { path, color } => write!(f, "SetColor({path:?}, {color:?})"),
            Change::Move { from, to } => write!(f, "Move({from:?} -> {to:?})"),
        }
    }
}

/// Items' tags and notes as they were before a change (an empty pair: none): what Undo puts back. Its `Debug` leaves
/// the notes out.
#[derive(Clone, PartialEq, Eq, Default)]
pub struct Saved(
    pub Vec<(String, Vec<String>, String)>,
    pub Vec<(String, Option<ColorLabel>)>,
);

impl fmt::Debug for Saved {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "Saved({} text, {} color items)",
            self.0.len(),
            self.1.len()
        )
    }
}

impl Saved {
    /// The changes that put these items back.
    pub fn changes(&self) -> Vec<Change> {
        self.0
            .iter()
            .map(|(path, tags, note)| Change::Set {
                path: path.clone(),
                tags: tags.clone(),
                note: note.clone(),
            })
            .chain(self.1.iter().map(|(path, color)| Change::SetColor {
                path: path.clone(),
                color: *color,
            }))
            .collect()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty() && self.1.is_empty()
    }
}

/// Lowercase path → lowercase tags of every tagged item: what a `tag:` search looks in. No notes.
#[derive(Clone, PartialEq, Eq, Default)]
pub struct Tagged(pub HashMap<String, Vec<String>>);

impl fmt::Debug for Tagged {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Tagged({} items)", self.0.len())
    }
}

/// What a store file holds: the items, or the format of a newer file this build does not read.
#[derive(Debug, PartialEq, Eq)]
pub enum Parsed {
    Items(Tags),
    Newer(u32),
    TooLarge,
}

/// Why the tags typed are refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TagError {
    TooLong,
    /// A control character (a comma splits).
    BadChar,
    TooMany,
}

#[derive(Clone, Default, PartialEq, Eq, Debug)]
pub struct Tags {
    /// By lowercase path.
    map: HashMap<String, Entry>,
}

/// The key of `path`: compared ignoring case, as the file system does.
pub fn key(path: &str) -> String {
    path.to_lowercase()
}

/// One tag as typed, trimmed: Ok when it is 1 to 32 characters without a control character or a comma.
fn tag(t: &str) -> Result<String, TagError> {
    let t = t.trim();
    if t.chars().any(|c| c.is_control() || c == ',') {
        Err(TagError::BadChar)
    } else if t.chars().count() > MAX_TAG_CHARS {
        Err(TagError::TooLong)
    } else {
        Ok(t.to_string())
    }
}

/// Tags typed comma-separated: trimmed, empty ones and repeats (ignoring case; the first spelling stays) left out.
pub fn split_tags(text: &str) -> Result<Vec<String>, TagError> {
    let mut out: Vec<String> = Vec::new();
    for t in text.split(',') {
        let t = tag(t)?;
        if !t.is_empty() && !out.iter().any(|o| o.to_lowercase() == t.to_lowercase()) {
            if out.len() == MAX_TAGS {
                return Err(TagError::TooMany);
            }
            out.push(t);
        }
    }
    Ok(out)
}

/// A note as typed: Windows' line breaks as `\n`, the other control characters but a tab gone, spaces at its ends trimmed.
pub fn clean_note(text: &str) -> String {
    text.replace("\r\n", "\n")
        .replace('\r', "\n")
        .chars()
        .filter(|&c| c == '\n' || c == '\t' || !c.is_control())
        .collect::<String>()
        .trim()
        .to_string()
}

/// Whether a note may be kept: at most 2,000 characters, and no control character but a line break or a tab.
pub fn note_ok(note: &str) -> bool {
    note.chars().count() <= MAX_NOTE_CHARS
        && note.chars().all(|c| c == '\n' || c == '\t' || !c.is_control())
}

/// Whether tags may be kept: at most 16, each valid, no repeat.
fn tags_ok(tags: &[String]) -> bool {
    tags.len() <= MAX_TAGS
        && tags.iter().enumerate().all(|(i, t)| {
            !t.is_empty()
                && tag(t).as_deref() == Ok(t.as_str())
                && !tags[..i].iter().any(|o| o.to_lowercase() == t.to_lowercase())
        })
}

/// A file system path filebox tags: a drive's (`C:\...`) or a share's (`\\server\share...`), no control character.
pub fn path_ok(path: &str) -> bool {
    let b = path.as_bytes();
    let drive = b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && b[2] == b'\\';
    let unc = b.len() > 2 && path.starts_with("\\\\") && !path.starts_with("\\\\?");
    (drive || unc)
        && path.encode_utf16().count() <= MAX_PATH_CHARS
        && !path.chars().any(char::is_control)
}

fn escape(note: &str) -> String {
    let mut out = String::with_capacity(note.len());
    for c in note.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            c => out.push(c),
        }
    }
    out
}

/// `escape` undone; None for an escape it does not write.
fn unescape(text: &str) -> Option<String> {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        out.push(match chars.next()? {
            '\\' => '\\',
            'n' => '\n',
            't' => '\t',
            _ => return None,
        });
    }
    Some(out)
}

/// Whether `path` (lowercase) is `dir` (lowercase) or below it.
fn at_or_below(path: &str, dir: &str) -> bool {
    path == dir
        || path
            .strip_prefix(dir)
            .is_some_and(|rest| rest.starts_with('\\') || dir.ends_with('\\'))
}

impl Tags {
    pub fn get(&self, path: &str) -> Option<&Entry> {
        self.map.get(&key(path))
    }

    pub fn len(&self) -> usize {
        self.map.len()
    }

    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }

    /// Whether `path` or anything below it has an entry: whether a rename of it moves any.
    pub fn any_at_or_below(&self, path: &str) -> bool {
        let k = key(path);
        self.map.contains_key(&k) || self.map.keys().any(|e| at_or_below(e, &k))
    }

    /// What `paths` hold now, as `Saved` keeps it.
    pub fn saved(&self, paths: &[String]) -> Saved {
        Saved(
            paths
                .iter()
                .map(|p| {
                    self.get(p).map_or((p.clone(), Vec::new(), String::new()), |e| {
                        (p.clone(), e.tags.clone(), e.note.clone())
                    })
                })
                .collect(),
            Vec::new(),
        )
    }

    /// Capture only the independently edited fields; undo replays over the
    /// current store without undoing changes to other fields in another window.
    pub fn saved_changes(&self, changes: &[Change]) -> Saved {
        let mut text = Vec::new();
        let mut color = Vec::new();
        for c in changes {
            match c {
                Change::Set { path, .. } => text.push(path.clone()),
                Change::SetColor { path, .. } => {
                    color.push((path.clone(), self.get(path).and_then(|e| e.color)))
                }
                Change::Move { .. } => {}
            }
        }
        let mut saved = self.saved(&text);
        saved.1 = color;
        saved
    }

    pub fn has_colors(&self) -> bool {
        self.map.values().any(|e| e.color.is_some())
    }

    /// Sparse, per-operation projection of colored direct children of one directory.
    /// Keys share the existing store's path identity; descendants are not included.
    pub fn directory_colors(&self, folder: &str) -> HashMap<String, ColorLabel> {
        let prefix = key(folder.trim_end_matches(['\\', '/'])) + "\\";
        self.map
            .iter()
            .filter_map(|(path, e)| {
                let child = path.strip_prefix(&prefix)?;
                (!child.is_empty() && !child.contains(['\\', '/'])).then_some((path, e.color?))
            })
            .map(|(path, color)| (path.clone(), color))
            .collect()
    }

    /// Every tag in use, each once (of several spellings the one that sorts first, so the answer does not depend on
    /// the map's order), most used first: what the tags field suggests.
    pub fn all_tags(&self) -> Vec<String> {
        let mut count: HashMap<String, (String, usize)> = HashMap::new();
        for t in self.map.values().flat_map(|e| &e.tags) {
            let seen = count.entry(t.to_lowercase()).or_insert_with(|| (t.clone(), 0));
            seen.1 += 1;
            if *t < seen.0 {
                seen.0 = t.clone();
            }
        }
        let mut v: Vec<(String, usize)> = count.into_values().collect();
        v.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.to_lowercase().cmp(&b.0.to_lowercase())));
        v.into_iter().map(|(t, _)| t).collect()
    }

    /// Stored path snapshot for a color collection; no filesystem work.
    /// Stable order makes a capped result deterministic across process runs.
    pub fn colored_paths(&self, color: ColorLabel) -> Vec<String> {
        let mut entries: Vec<_> = self.map.iter().filter(|(_, e)| e.color == Some(color)).collect();
        entries.sort_unstable_by_key(|(key, _)| *key);
        entries.into_iter().map(|(_, e)| e.path.clone()).collect()
    }

    /// The `tag:` search's view of the store.
    pub fn tagged(&self) -> Tagged {
        Tagged(
            self.map
                .iter()
                .filter(|(_, e)| !e.tags.is_empty())
                .map(|(k, e)| (k.clone(), e.tags.iter().map(|t| t.to_lowercase()).collect()))
                .collect(),
        )
    }

    /// Applies `c` at time `now`; whether anything changed. A change that breaks a limit changes nothing.
    pub fn apply(&mut self, c: &Change, now: u64) -> bool {
        let changed = match c {
            Change::Set { path, tags, note } => {
                if !path_ok(path) || !tags_ok(tags) || !note_ok(note) {
                    return false;
                }
                let k = key(path);
                let color = self.map.get(&k).and_then(|e| e.color);
                if tags.is_empty() && note.is_empty() && color.is_none() {
                    self.map.remove(&k).is_some()
                } else if self
                    .map
                    .get(&k)
                    .is_some_and(|e| e.tags == *tags && e.note == *note && e.path == *path)
                {
                    false
                } else {
                    self.map.insert(
                        k,
                        Entry {
                            path: path.clone(),
                            tags: tags.clone(),
                            note: note.clone(),
                            color,
                            stamp: now,
                        },
                    );
                    true
                }
            }
            Change::SetColor { path, color } => {
                if !path_ok(path) {
                    return false;
                }
                let k = key(path);
                if self.map.get(&k).and_then(|e| e.color) == *color {
                    false
                } else if color.is_none()
                    && self.map.get(&k).is_some_and(|e| e.tags.is_empty() && e.note.is_empty())
                {
                    self.map.remove(&k);
                    true
                } else {
                    let e = self.map.entry(k).or_insert_with(|| Entry {
                        path: path.clone(),
                        ..Entry::default()
                    });
                    e.color = *color;
                    e.stamp = now;
                    true
                }
            }
            Change::Move { from, to } => self.move_keys(from, to, now),
        };
        self.cap();
        changed
    }

    /// `from` became `to`: its entry and every entry below it move. An entry already at the new key is replaced (it
    /// belonged to an item that is gone). The same move again changes nothing.
    fn move_keys(&mut self, from: &str, to: &str, now: u64) -> bool {
        if !path_ok(from) || !path_ok(to) {
            return false;
        }
        let (kf, kt) = (key(from), key(to));
        if kf == kt {
            // A change of case only: the entry stays and shows the new spelling.
            return match self.map.get_mut(&kf) {
                Some(e) if e.path != to => {
                    (e.path, e.stamp) = (to.to_string(), now);
                    true
                }
                _ => false,
            };
        }
        // A folder moved into itself cannot happen; its keys would chase each other.
        if at_or_below(&kt, &kf) {
            return false;
        }
        let moving: Vec<String> =
            self.map.keys().filter(|k| at_or_below(k, &kf)).cloned().collect();
        // Validate every resulting path before changing the map. A move
        // that would exceed a path limit must not silently drop descendants.
        let mut destinations = Vec::with_capacity(moving.len());
        let mut path_bytes = 0usize;
        for k in &moving {
            let Some(e) = self.map.get(k) else {
                return false;
            };
            // What follows the folder's name in the entry's own spelling (the same length as `from`'s, unless the case
            // of a letter changes its length: then the key's).
            let rest = e
                .path
                .get(from.len()..)
                .filter(|_| e.path.get(..from.len()).is_some_and(|p| key(p) == kf))
                .unwrap_or(&k[kf.len()..])
                .to_string();
            let path = format!("{to}{rest}");
            path_bytes = path_bytes.saturating_add(path.len());
            if path_bytes > MAX_STORE_BYTES || !path_ok(&path) {
                return false;
            }
            destinations.push(path);
        }
        let moved: Vec<_> = moving
            .into_iter()
            .zip(destinations)
            .filter_map(|(k, path)| {
                self.map.remove(&k).map(|e| {
                    (
                        key(&path),
                        Entry {
                            path,
                            stamp: now,
                            ..e
                        },
                    )
                })
            })
            .collect();
        let any = !moved.is_empty();
        self.map.extend(moved);
        any
    }

    /// Past MAX_ITEMS the entries changed longest ago go.
    fn cap(&mut self) {
        if self.map.len() <= MAX_ITEMS {
            return;
        }
        let mut by_age: Vec<(u64, String)> =
            self.map.iter().map(|(k, e)| (e.stamp, k.clone())).collect();
        by_age.sort();
        for (_, k) in by_age.into_iter().take(self.map.len() - MAX_ITEMS) {
            self.map.remove(&k);
        }
    }

    /// The file's text, newest first (then by path, so the same store always writes the same text).
    pub fn format(&self) -> Option<String> {
        self.format_with_limit(MAX_STORE_BYTES)
    }

    fn format_with_limit(&self, limit: usize) -> Option<String> {
        let mut entries: Vec<_> = self.map.iter().collect();
        entries.sort_by(|(ka, a), (kb, b)| b.stamp.cmp(&a.stamp).then_with(|| ka.cmp(kb)));
        let mut out = format!("format={FORMAT}\n");
        if out.len() > limit {
            return None;
        }
        for (_, e) in entries {
            let line = format!(
                "{}\t{}\t{}\t{}\t{}\n",
                e.stamp,
                e.tags.join(","),
                escape(&e.note),
                e.color.map_or("", ColorLabel::key),
                e.path
            );
            if line.len() > limit - out.len() {
                return None;
            }
            out.push_str(&line);
        }
        Some(out)
    }

    /// Reads a store file's bytes. A line that breaks a rule is skipped; bytes that are not UTF-8 cost only their line.
    /// Of two lines for one item the newer stays.
    pub fn parse(bytes: &[u8]) -> Parsed {
        if bytes.len() > MAX_STORE_BYTES {
            return Parsed::TooLarge;
        }
        let mut t = Tags::default();
        let mut format = 1; // legacy headerless files
        for raw in bytes.split(|&b| b == b'\n') {
            if raw.len() > MAX_LINE {
                continue;
            }
            let Ok(line) = std::str::from_utf8(raw) else {
                continue;
            };
            let line = line.strip_suffix('\r').unwrap_or(line);
            if let Some(v) = line.strip_prefix("format=") {
                let v = v.trim();
                // A number too large to read is a newer format too.
                let f = v.parse::<u32>().unwrap_or(
                    if !v.is_empty() && v.bytes().all(|b| b.is_ascii_digit()) {
                        u32::MAX
                    } else {
                        0
                    },
                );
                if f > FORMAT {
                    return Parsed::Newer(f);
                }
                format = if f == FORMAT { FORMAT } else { 1 };
                continue;
            }
            let mut f = line.splitn(if format == 2 { 5 } else { 4 }, '\t');
            let (Some(stamp), Some(tags), Some(note)) = (f.next(), f.next(), f.next()) else {
                continue;
            };
            let color = if format == 2 {
                match f.next() {
                    Some("") => None,
                    Some(key) => {
                        let Some(c) = ColorLabel::from_key(key) else {
                            continue;
                        };
                        Some(c)
                    }
                    None => continue,
                }
            } else {
                None
            };
            let Some(path) = f.next() else {
                continue;
            };
            let (Ok(stamp), Some(note)) = (stamp.parse::<u64>(), unescape(note)) else {
                continue;
            };
            let tags: Vec<String> = if tags.is_empty() {
                Vec::new()
            } else {
                tags.split(',').take(MAX_TAGS + 1).map(str::to_string).collect()
            };
            if !path_ok(path)
                || !tags_ok(&tags)
                || !note_ok(&note)
                || tags.is_empty() && note.is_empty() && color.is_none()
            {
                continue;
            }
            let e = Entry {
                path: path.to_string(),
                tags,
                note,
                color,
                stamp,
            };
            let k = key(path);
            if t.map.get(&k).is_none_or(|o| o.stamp < e.stamp) {
                t.map.insert(k, e);
                if t.map.len() >= MAX_ITEMS * 2 {
                    t.cap();
                }
            }
        }
        t.cap();
        Parsed::Items(t)
    }
}

#[cfg(test)]
#[path = "tags_tests.rs"]
mod tests;

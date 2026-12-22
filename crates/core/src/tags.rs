//! Tags (short labels) and a note (free text) on file system items, kept in rexplorer's own `tags.txt` in the profile
//! folder, never in the files. Pure logic: the file's format, its limits (the file is untrusted input), the changes and
//! how they replay over what another window wrote meanwhile. The window side is crates\app\src\tags.rs.
//!
//! The file: a `format=` line, then one item per line, tab-separated, the path last (a path holds anything but a tab or
//! a line break): `stamp tags note path`. `stamp` is when the item last changed (seconds since 1970; the oldest go first
//! past the cap), `tags` are comma-separated, and the note has `\\`, `\n` and `\t` escaped.

use std::collections::HashMap;
use std::fmt;

/// This build's format of tags.txt. A file of a newer one is left alone and the feature is read only.
pub const FORMAT: u32 = 1;
pub const MAX_TAG_CHARS: usize = 32;
pub const MAX_TAGS: usize = 16;
pub const MAX_NOTE_CHARS: usize = 2_000;
pub const MAX_ITEMS: usize = 20_000;
/// Windows' longest path, in UTF-16 units (a char is never fewer).
const MAX_PATH_CHARS: usize = 32_767;
/// A line longer than every valid one can be (a 2,000-char note of 4-byte chars, all escaped: 16,000 bytes; a long path
/// in 3-byte chars: 98,301) is skipped before it is looked at.
const MAX_LINE: usize = 128 * 1024;

/// One item's tags and note.
#[derive(Clone, PartialEq, Eq, Default)]
pub struct Entry {
    /// The path as it was given (its case kept); the map's key is its lowercase form.
    pub path: String,
    pub tags: Vec<String>,
    pub note: String,
    pub stamp: u64,
}

// A note is the person's private text: it never goes into a log or a crash report through `{:?}`.
impl fmt::Debug for Entry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Entry")
            .field("path", &self.path)
            .field("tags", &self.tags)
            .field("note_chars", &self.note.chars().count())
            .field("stamp", &self.stamp)
            .finish()
    }
}

/// One change to the store. Changes are kept until written, and replayed over the file read again just before the write,
/// so what another window wrote meanwhile stays.
#[derive(Clone, PartialEq, Eq)]
pub enum Change {
    /// The item's tags and note become these; none of either forgets the item.
    Set {
        path: String,
        tags: Vec<String>,
        note: String,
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
            Change::Move { from, to } => write!(f, "Move({from:?} -> {to:?})"),
        }
    }
}

/// Items' tags and notes as they were before a change (an empty pair: none): what Undo puts back. Its `Debug` leaves
/// the notes out.
#[derive(Clone, PartialEq, Eq, Default)]
pub struct Saved(pub Vec<(String, Vec<String>, String)>);

impl fmt::Debug for Saved {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Saved({} items)", self.0.len())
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
            .collect()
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
            out.push(t);
        }
    }
    if out.len() > MAX_TAGS {
        Err(TagError::TooMany)
    } else {
        Ok(out)
    }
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

/// A file system path rexplorer tags: a drive's (`C:\...`) or a share's (`\\server\share...`), no control character.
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
        )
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
                if tags.is_empty() && note.is_empty() {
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
                            stamp: now,
                        },
                    );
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
        let mut moved = Vec::new();
        for k in moving {
            let Some(e) = self.map.remove(&k) else {
                continue;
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
            if path_ok(&path) {
                moved.push((
                    key(&path),
                    Entry {
                        path,
                        stamp: now,
                        ..e
                    },
                ));
            }
        }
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
    pub fn format(&self) -> String {
        let mut entries: Vec<&Entry> = self.map.values().collect();
        entries.sort_by(|a, b| b.stamp.cmp(&a.stamp).then_with(|| key(&a.path).cmp(&key(&b.path))));
        let mut out = format!("format={FORMAT}\n");
        for e in entries {
            out.push_str(&format!(
                "{}\t{}\t{}\t{}\n",
                e.stamp,
                e.tags.join(","),
                escape(&e.note),
                e.path
            ));
        }
        out
    }

    /// Reads a store file's bytes. A line that breaks a rule is skipped; bytes that are not UTF-8 cost only their line.
    /// Of two lines for one item the newer stays.
    pub fn parse(bytes: &[u8]) -> Parsed {
        let mut t = Tags::default();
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
                continue;
            }
            let mut f = line.splitn(4, '\t');
            let (Some(stamp), Some(tags), Some(note), Some(path)) =
                (f.next(), f.next(), f.next(), f.next())
            else {
                continue;
            };
            let (Ok(stamp), Some(note)) = (stamp.parse::<u64>(), unescape(note)) else {
                continue;
            };
            let tags: Vec<String> = if tags.is_empty() {
                Vec::new()
            } else {
                tags.split(',').map(str::to_string).collect()
            };
            if !path_ok(path)
                || !tags_ok(&tags)
                || !note_ok(&note)
                || tags.is_empty() && note.is_empty()
            {
                continue;
            }
            let e = Entry {
                path: path.to_string(),
                tags,
                note,
                stamp,
            };
            let k = key(path);
            if t.map.get(&k).is_none_or(|o| o.stamp < e.stamp) {
                t.map.insert(k, e);
            }
        }
        t.cap();
        Parsed::Items(t)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set(path: &str, tags: &[&str], note: &str) -> Change {
        Change::Set {
            path: path.into(),
            tags: tags.iter().map(|t| t.to_string()).collect(),
            note: note.into(),
        }
    }

    fn mv(from: &str, to: &str) -> Change {
        Change::Move {
            from: from.into(),
            to: to.into(),
        }
    }

    fn items(p: Parsed) -> Tags {
        match p {
            Parsed::Items(t) => t,
            Parsed::Newer(f) => panic!("newer {f}"),
        }
    }

    fn round(t: &Tags) -> Tags {
        items(Tags::parse(t.format().as_bytes()))
    }

    #[test]
    fn tags_typed_are_trimmed_checked_and_kept_once() {
        assert_eq!(
            split_tags(" work , Home,,work, WORK "),
            Ok(vec!["work".to_string(), "Home".to_string()])
        );
        assert_eq!(split_tags(""), Ok(vec![]));
        assert_eq!(split_tags(&"x".repeat(32)), Ok(vec!["x".repeat(32)]));
        assert_eq!(split_tags(&"é".repeat(33)), Err(TagError::TooLong));
        assert_eq!(split_tags("a\tb"), Err(TagError::BadChar));
        assert_eq!(split_tags("a\nb"), Err(TagError::BadChar));
        let many: Vec<String> = (0..17).map(|i| format!("t{i}")).collect();
        assert_eq!(split_tags(&many.join(",")), Err(TagError::TooMany));
        assert_eq!(split_tags(&many[..16].join(",")).map(|v| v.len()), Ok(16));
        assert_eq!(clean_note(" a\r\nb\rc\u{7}\td "), "a\nb\nc\td");
        assert!(note_ok(&"n".repeat(2000)) && !note_ok(&"n".repeat(2001)) && !note_ok("a\u{0}b"));
    }

    #[test]
    fn limits_hold_on_input_and_on_load() {
        let mut t = Tags::default();
        assert!(!t.apply(&set("C:\\a", &["x"; 2], ""), 1), "a repeat");
        assert!(!t.apply(&set("C:\\a", &["a,b"], ""), 1), "a comma");
        assert!(!t.apply(&set("C:\\a", &[""], ""), 1), "an empty tag");
        assert!(
            !t.apply(&set("C:\\a", &[], &"n".repeat(2001)), 1),
            "a long note"
        );
        assert!(
            !t.apply(&set("relative\\a", &["x"], ""), 1)
                && !t.apply(&set("ftp://h/a", &["x"], ""), 1)
                && !t.apply(
                    &set("::{20D04FE0-3AEA-1069-A2D8-08002B30309D}", &["x"], ""),
                    1
                )
        );
        assert!(t.is_empty());
        let long_tag = format!("5\t{}\t\tC:\\long-tag", "x".repeat(33));
        let long_note = format!("5\t\t{}\tC:\\long-note", "n".repeat(2001));
        let lines = [
            "format=1",
            "5\tok\t\tC:\\ok",
            "5\ta,a\t\tC:\\repeat",
            "5\ta,,b\t\tC:\\empty-tag",
            &long_tag,
            &long_note,
            "5\t\t\tC:\\nothing",
            "x\tok\t\tC:\\bad-stamp",
            "5\tok\tbad\\qescape\tC:\\bad-escape",
            "5\tok\t\tnot-a-path",
            "5\tok\t\t",
            "5\tok",
        ];
        let t = items(Tags::parse(lines.join("\r\n").as_bytes()));
        assert_eq!(t.len(), 1);
        assert_eq!(
            t.get("c:\\OK").map(|e| e.tags.clone()),
            Some(vec!["ok".to_string()])
        );
    }

    #[test]
    fn the_file_round_trips_the_largest_entry() {
        let mut t = Tags::default();
        let tags: Vec<String> =
            (0..16).map(|i| format!("{i:x}{}", "\u{1F600}".repeat(31))).collect();
        let note = "\\\n\t\\n".repeat(400);
        assert_eq!(note.chars().count(), 2000);
        let path = format!("C:\\{}", "\u{4E2D}".repeat(30_000));
        assert!(t.apply(
            &Change::Set {
                path: path.clone(),
                tags: tags.clone(),
                note: note.clone()
            },
            7
        ));
        assert!(t.apply(
            &set("\\\\server\\share\\b.txt", &["two words"], "line 1\nline 2"),
            9
        ));
        let back = round(&t);
        assert_eq!(back, t);
        assert_eq!(
            back.get(&path).map(|e| (e.tags.clone(), e.note.clone(), e.stamp)),
            Some((tags, note, 7))
        );
        assert!(
            t.format()
                .starts_with("format=1\n9\ttwo words\tline 1\\nline 2\t\\\\server\\share\\b.txt\n"),
            "newest first"
        );
    }

    #[test]
    fn keys_ignore_case_and_an_empty_set_forgets() {
        let mut t = Tags::default();
        assert!(t.apply(&set("C:\\Dir\\A.txt", &["x"], ""), 1));
        assert!(
            !t.apply(&set("C:\\Dir\\A.txt", &["x"], ""), 2),
            "the same again changes nothing"
        );
        assert_eq!(
            t.get("c:\\dir\\a.TXT").map(|e| e.path.as_str()),
            Some("C:\\Dir\\A.txt")
        );
        assert!(t.apply(&set("c:\\dir\\a.txt", &[], ""), 3));
        assert!(t.is_empty());
        assert!(!t.apply(&set("c:\\dir\\a.txt", &[], ""), 3));
    }

    #[test]
    fn a_rename_moves_the_entry_and_everything_below_a_folder() {
        let mut t = Tags::default();
        for p in [
            "C:\\A",
            "C:\\A\\x.txt",
            "C:\\A\\Sub\\y.txt",
            "C:\\AB\\z.txt",
            "C:\\B\\stale.txt",
        ] {
            t.apply(&set(p, &["t"], ""), 1);
        }
        assert!(t.apply(&mv("C:\\a", "C:\\B"), 5));
        let mut paths: Vec<&str> = t.map.values().map(|e| e.path.as_str()).collect();
        paths.sort();
        assert_eq!(
            paths,
            [
                "C:\\AB\\z.txt",
                "C:\\B",
                "C:\\B\\Sub\\y.txt",
                "C:\\B\\stale.txt",
                "C:\\B\\x.txt"
            ],
            "C:\\AB is not below C:\\A"
        );
        assert!(t.get("C:\\B\\x.txt").is_some_and(|e| e.stamp == 5));
        assert!(
            !t.apply(&mv("C:\\A", "C:\\B"), 6),
            "the same move again changes nothing"
        );
        // A file moved onto the name of an entry that is gone replaces it.
        t.apply(&set("C:\\B\\old.txt", &["old"], ""), 1);
        t.apply(&set("C:\\new.txt", &["new"], ""), 1);
        assert!(t.apply(&mv("C:\\new.txt", "C:\\B\\old.txt"), 7));
        assert_eq!(
            t.get("C:\\B\\old.txt").map(|e| e.tags.clone()),
            Some(vec!["new".to_string()])
        );
        assert!(t.get("C:\\new.txt").is_none());
        // A change of case keeps the entry and its new spelling.
        assert!(t.apply(&mv("C:\\B\\x.txt", "C:\\B\\X.TXT"), 8));
        assert_eq!(
            t.get("c:\\b\\x.txt").map(|e| e.path.as_str()),
            Some("C:\\B\\X.TXT")
        );
        assert!(
            t.any_at_or_below("c:\\b")
                && t.any_at_or_below("C:\\B\\Sub")
                && !t.any_at_or_below("C:\\B\\S")
                && !t.any_at_or_below("C:\\none")
        );
        // Into itself: nothing; an item nobody tagged: nothing.
        assert!(
            !t.apply(&mv("C:\\B", "C:\\B\\inner"), 9) && !t.apply(&mv("C:\\none", "C:\\other"), 9)
        );
        assert!(t.apply(&mv("C:\\AB", "D:\\AB"), 9) && t.get("D:\\AB\\z.txt").is_some());
    }

    #[test]
    fn changes_replayed_over_another_windows_file_keep_both() {
        // Window B wrote x.txt's tag and a child of folder A meanwhile; window A tagged y.txt and renamed folder A.
        let mut disk = Tags::default();
        disk.apply(&set("C:\\x.txt", &["from-b"], ""), 1);
        disk.apply(&set("C:\\A\\child.txt", &["b-child"], ""), 1);
        let pending = [set("C:\\y.txt", &["from-a"], "note"), mv("C:\\A", "C:\\Renamed")];
        let mut merged = round(&disk);
        for c in &pending {
            merged.apply(c, 2);
        }
        assert_eq!(
            merged.get("C:\\x.txt").map(|e| e.tags.clone()),
            Some(vec!["from-b".to_string()])
        );
        assert_eq!(
            merged.get("C:\\y.txt").map(|e| e.note.clone()),
            Some("note".to_string())
        );
        assert!(
            merged.get("C:\\Renamed\\child.txt").is_some()
                && merged.get("C:\\A\\child.txt").is_none(),
            "the other window's child follows the rename"
        );
    }

    #[test]
    fn the_oldest_change_goes_past_the_cap() {
        let mut t = Tags::default();
        for i in 0..MAX_ITEMS + 3 {
            t.map.insert(
                format!("c:\\f{i}"),
                Entry {
                    path: format!("C:\\f{i}"),
                    tags: vec!["t".into()],
                    note: String::new(),
                    stamp: i as u64,
                },
            );
        }
        t.apply(&set("C:\\newest", &["n"], ""), u64::MAX);
        assert_eq!(t.len(), MAX_ITEMS);
        assert!(
            t.get("C:\\f0").is_none()
                && t.get("C:\\f3").is_none()
                && t.get("C:\\f4").is_some()
                && t.get("C:\\newest").is_some()
        );
        assert_eq!(round(&t).len(), MAX_ITEMS);
    }

    #[test]
    fn a_newer_format_is_not_read() {
        assert_eq!(
            Tags::parse(b"format=2\n5\tok\t\tC:\\ok\n"),
            Parsed::Newer(2)
        );
        assert_eq!(
            Tags::parse(b"5\tok\t\tC:\\ok\nformat=99999999999999999999\n"),
            Parsed::Newer(u32::MAX)
        );
        assert!(matches!(Tags::parse(b"format=1\nformat=x\n"), Parsed::Items(t) if t.is_empty()));
    }

    #[test]
    fn bytes_that_are_not_utf8_cost_only_their_line() {
        let mut b = b"format=1\n5\tok\t\tC:\\ok\n5\tbad\t\tC:\\".to_vec();
        b.extend([0xFF, 0xFE, b'\n']);
        b.extend(b"6\tok2\t\tC:\\ok2\n");
        assert_eq!(items(Tags::parse(&b)).len(), 2);
        // Of two lines for one item, the newer.
        let t = items(Tags::parse(b"9\tnew\t\tC:\\a\n3\told\t\tc:\\A\n"));
        assert_eq!(
            t.get("C:\\a").map(|e| e.tags.clone()),
            Some(vec!["new".to_string()])
        );
    }

    #[test]
    fn the_debug_text_leaves_notes_out() {
        let secret = "my private words";
        let e = Entry {
            path: "C:\\a".into(),
            tags: vec![],
            note: secret.into(),
            stamp: 1,
        };
        let s = format!(
            "{e:?} {:?} {:?}",
            set("C:\\a", &[], secret),
            Saved(vec![("C:\\a".into(), vec![], secret.into())])
        );
        assert!(!s.contains(secret), "{s}");
    }

    #[test]
    fn suggestions_and_search_view() {
        let mut t = Tags::default();
        t.apply(&set("C:\\a", &["Work", "x"], ""), 1);
        t.apply(&set("C:\\b", &["work"], "note only"), 1);
        t.apply(&set("C:\\c", &[], "note only"), 1);
        assert_eq!(t.all_tags(), ["Work", "x"]);
        let v = t.tagged();
        assert_eq!(v.0.len(), 2);
        assert_eq!(
            v.0.get("c:\\a"),
            Some(&vec!["work".to_string(), "x".to_string()])
        );
        assert_eq!(
            t.saved(&["C:\\b".into(), "C:\\none".into()]).0,
            [
                ("C:\\b".into(), vec!["work".into()], "note only".into()),
                ("C:\\none".into(), vec![], String::new())
            ]
        );
    }

    #[test]
    fn random_bytes_never_panic() {
        // A tiny xorshift, no dependency; pieces of real lines among the junk so the checks are reached.
        const T: &[&[u8]] = &[
            b"format=",
            b"1",
            b"2",
            b"\t",
            b"\n",
            b"\r\n",
            b",",
            b"\\",
            b"\\n",
            b"\\t",
            b"\\q",
            b"C:\\",
            b"\\\\s\\h",
            b"x",
            b"99999999999999999999999",
            b"\xFF",
            b"\xC3\xA9",
            b"\x00",
            b"tag",
        ];
        let mut s = 0x9E37_79B9_7F4A_7C15u64;
        let mut next = move || {
            s ^= s << 13;
            s ^= s >> 7;
            s ^= s << 17;
            s
        };
        let mut kept = 0;
        for seed in 0..3000u64 {
            let n = next() % 200;
            let mut junk = |n: u64| -> Vec<u8> {
                (0..n)
                    .flat_map(|_| T[(next() % T.len() as u64) as usize].iter().copied())
                    .collect()
            };
            let mut bytes = junk(n);
            // Valid lines with one field (or none) swapped for junk.
            for l in 0..6u64 {
                let mut f: Vec<Vec<u8>> = vec![
                    b"5".to_vec(),
                    b"tag,t2".to_vec(),
                    b"n\\nx".to_vec(),
                    format!("C:\\p{}", (seed + l) % 4).into_bytes(),
                ];
                if let Some(x) = f.get_mut(((seed * 6 + l) % 5) as usize) {
                    *x = junk(3);
                }
                bytes.push(b'\n');
                bytes.extend(f.join(&b'\t'));
            }
            if let Parsed::Items(t) = Tags::parse(&bytes) {
                assert!(t.len() <= MAX_ITEMS);
                for e in t.map.values() {
                    assert!(
                        path_ok(&e.path)
                            && tags_ok(&e.tags)
                            && note_ok(&e.note)
                            && !(e.tags.is_empty() && e.note.is_empty())
                    );
                }
                assert_eq!(round(&t), t, "{:?}", String::from_utf8_lossy(&bytes));
                kept += t.len();
            }
        }
        assert!(kept > 50, "valid lines must come through: {kept}");
    }
}

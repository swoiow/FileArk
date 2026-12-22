//! Fuzzy matching for the folder palette, plus the recent-folders list it ranks. Pure Rust, no Win32.

use std::path::PathBuf;

const RECENT_CAP: usize = 200;

fn lower(c: char) -> char {
    c.to_lowercase().next().unwrap_or(c)
}

fn is_sep(c: char) -> bool {
    matches!(c, '\\' | '/' | '_' | '-' | '.' | ' ')
}

/// fzf-like subsequence score; `None` unless every query char appears in order.
/// Leftmost greedy match (shortcut: not optimal alignment; upgrade if ranking feels off).
pub fn score(candidate: &str, query: &str) -> Option<i32> {
    let mut q = query.chars().map(lower).peekable();
    let mut total = 0i32;
    let mut prev: Option<usize> = None; // index of previous match
    let mut prev_char: Option<char> = None;
    for (i, c) in candidate.chars().enumerate() {
        if let Some(&want) = q.peek()
            && lower(c) == want
        {
            q.next();
            total += 16;
            if prev_char.is_none_or(is_sep) {
                total += 8;
            }
            match prev {
                Some(p) if p + 1 == i => total += 8,
                Some(p) => total -= (i - p - 1) as i32,
                None => {}
            }
            prev = Some(i);
        }
        prev_char = Some(c);
    }
    if q.peek().is_some() {
        return None;
    }
    if query.is_empty() {
        return Some(0);
    }
    Some(total - (candidate.len() / 8) as i32)
}

pub struct Candidate {
    pub text: String,
    pub target: String,
}

pub fn rank<'a>(cands: &'a [Candidate], query: &str, limit: usize) -> Vec<(&'a Candidate, i32)> {
    let mut v: Vec<_> =
        cands.iter().filter_map(|c| score(&c.text, query).map(|s| (c, s))).collect();
    v.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.text.cmp(&b.0.text)));
    v.truncate(limit);
    v
}

pub struct Recent {
    path: PathBuf,
    items: Vec<String>,
    cap: usize,
}

impl Recent {
    pub fn load(path: PathBuf) -> Recent {
        Recent::load_capped(path, RECENT_CAP)
    }

    /// A list of at most `cap` lines (the past searches keep 20).
    pub fn load_capped(path: PathBuf, cap: usize) -> Recent {
        let mut r = Recent {
            path,
            items: Vec::new(),
            cap,
        };
        r.reload();
        r
    }

    pub fn push(&mut self, target: &str) {
        // One place per line in the file: a name with a line break (an FTP server's, an archive's) would add places.
        if target.chars().any(char::is_control) {
            return;
        }
        self.remove(target);
        self.items.insert(0, target.to_string());
        self.items.truncate(self.cap);
    }

    /// Reads the file again: another window may have written it since. A file that cannot be read now (another
    /// window is replacing it) leaves the list as it was; a missing one empties it.
    pub fn reload(&mut self) {
        match std::fs::read_to_string(&self.path) {
            Ok(s) => {
                self.items =
                    s.lines().filter(|l| !l.is_empty()).map(String::from).take(self.cap).collect()
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => self.items.clear(),
            Err(_) => {}
        }
    }

    pub fn items(&self) -> &[String] {
        &self.items
    }

    pub fn save(&self) {
        let _ = crate::settings::write_atomic(&self.path, self.items.join("\n"));
    }

    pub fn clear(&mut self) {
        self.items.clear();
    }

    pub fn remove(&mut self, target: &str) {
        let t = target.to_lowercase();
        self.items.retain(|i| i.to_lowercase() != t);
    }
}

#[cfg(test)]
#[path = "fuzzy_tests.rs"]
mod tests;

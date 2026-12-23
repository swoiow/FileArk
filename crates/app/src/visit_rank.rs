//! Bounded, deterministic ranking for Filebox-owned user visits. No Windows
//! last-access timestamps (which may be disabled or reflect antivirus reads).
use std::collections::BTreeMap;

pub(crate) const CAP: usize = 256;
const MAX_PATH_BYTES: usize = 8192;
pub(crate) const MAX_BYTES: usize = (MAX_PATH_BYTES + 96) * CAP + 128;
const UNIT: u32 = 1024;
const MAX_WEIGHT: u32 = 32 * UNIT;
const HALF_LIFE_MS: u64 = 7 * 24 * 60 * 60 * 1000;
const REPEAT_MS: u64 = 20_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Kind {
    Folder,
    File,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Visit {
    pub kind: Kind,
    pub path: String,
    pub last: u64,
    weight: u32,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct History {
    // A clear epoch invalidates older unsaved events in other windows.
    cleared: u64,
    items: BTreeMap<(Kind, String), Visit>,
}

/// Exact canonical spelling except the drive letter. Never case-fold path
/// components: a case-sensitive NTFS folder can have two distinct children.
pub(crate) fn key(path: &str) -> Option<String> {
    let b = path.as_bytes();
    if b.len() < 3
        || b.len() > MAX_PATH_BYTES
        || !b[0].is_ascii_alphabetic()
        || b[1] != b':'
        || b[2] != b'\\'
        || path.contains(['\r', '\n', '\t', '\0'])
    {
        return None;
    }
    let mut p = path.to_string();
    p[..1].make_ascii_lowercase();
    while p.len() > 3 && p.ends_with('\\') {
        p.pop();
    }
    if p.len() > 3
        && p[3..].split('\\').any(|part| {
            part.is_empty()
                || matches!(part, "." | "..")
                || part.contains([':', '*', '?', '<', '>', '|'])
        })
    {
        return None;
    }
    Some(p)
}

/// Piecewise linear interpolation of a 7-day half-life, integer only.
fn decayed(weight: u32, age: u64) -> u32 {
    let whole = age / HALF_LIFE_MS;
    if whole >= 32 {
        return 0;
    }
    let w = u64::from(weight >> whole);
    let within = age % HALF_LIFE_MS;
    (w - w * within / (2 * HALF_LIFE_MS)) as u32
}

impl History {
    pub(crate) fn clear(&mut self, at: u64) {
        self.cleared = self.cleared.max(at);
        self.items.retain(|_, e| e.last > self.cleared);
    }

    pub(crate) fn record(&mut self, kind: Kind, path: &str, at: u64) {
        if at <= self.cleared {
            return;
        }
        let Some(key) = key(path) else { return };
        let k = (kind, key);
        if let Some(old) = self.items.get_mut(&k) {
            if at <= old.last.saturating_add(REPEAT_MS) {
                return;
            }
            old.weight = decayed(old.weight, at - old.last).saturating_add(UNIT).min(MAX_WEIGHT);
            old.last = at;
            old.path = path.into();
        } else {
            self.items.insert(
                k,
                Visit {
                    kind,
                    path: path.into(),
                    last: at,
                    weight: UNIT,
                },
            );
        }
        self.trim(at);
    }

    fn trim(&mut self, at: u64) {
        while self.items.len() > CAP {
            if let Some(k) = self
                .items
                .iter()
                .min_by_key(|(_, e)| (decayed(e.weight, at.saturating_sub(e.last)), e.last))
                .map(|(k, _)| k.clone())
            {
                self.items.remove(&k);
            }
        }
    }

    pub(crate) fn ranked(&self, kind: Kind, at: u64, cap: usize) -> Vec<Visit> {
        let mut out: Vec<_> = self
            .items
            .values()
            .filter(|e| e.kind == kind && decayed(e.weight, at.saturating_sub(e.last)) > 0)
            .collect();
        out.sort_by_key(|e| {
            std::cmp::Reverse((decayed(e.weight, at.saturating_sub(e.last)), e.last))
        });
        out.into_iter().take(cap).cloned().collect()
    }

    pub(crate) fn encode(&self) -> String {
        let mut text = format!("format=1\ncleared={}\n", self.cleared);
        for e in self.items.values() {
            let kind = if e.kind == Kind::Folder { "d" } else { "f" };
            text.push_str(&format!("{kind}\t{}\t{}\t{}\n", e.last, e.weight, e.path));
        }
        text
    }

    /// Damaged/unknown files are not overwritten. A strict cap means even
    /// corrupted input cannot create unbounded allocations.
    pub(crate) fn decode(text: &str) -> Option<Self> {
        if text.len() > MAX_BYTES {
            return None;
        }
        let mut lines = text.lines();
        if lines.next()? != "format=1" {
            return None;
        }
        let cleared = lines.next()?.strip_prefix("cleared=")?.parse().ok()?;
        let mut h = Self {
            cleared,
            items: BTreeMap::new(),
        };
        for line in lines {
            if h.items.len() >= CAP {
                return None;
            }
            let mut f = line.splitn(4, '\t');
            let kind = match f.next()? {
                "d" => Kind::Folder,
                "f" => Kind::File,
                _ => return None,
            };
            let last: u64 = f.next()?.parse().ok()?;
            let weight: u32 = f.next()?.parse().ok()?;
            let path = f.next()?;
            if last <= cleared || weight == 0 || weight > MAX_WEIGHT {
                return None;
            }
            let k = (kind, key(path)?);
            if h.items
                .insert(
                    k,
                    Visit {
                        kind,
                        path: path.into(),
                        last,
                        weight,
                    },
                )
                .is_some()
            {
                return None;
            }
        }
        Some(h)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn frequency_wins_recent_tie_but_decays() {
        let mut h = History::default();
        for i in 1..=4 {
            h.record(Kind::Folder, r"C:\work", i * REPEAT_MS * 2);
        }
        h.record(Kind::Folder, r"C:\once", 10 * REPEAT_MS);
        assert_eq!(
            h.ranked(Kind::Folder, 10 * REPEAT_MS, 1)[0].path,
            r"C:\work"
        );
        h.record(Kind::Folder, r"C:\new", HALF_LIFE_MS * 4);
        assert_eq!(
            h.ranked(Kind::Folder, HALF_LIFE_MS * 4, 1)[0].path,
            r"C:\new"
        );
    }
    #[test]
    fn clear_blocks_inflight_events_and_case_twins_survive() {
        let mut h = History::default();
        h.record(Kind::File, r"C:\x\A", 1);
        h.record(Kind::File, r"c:\x\a", 2);
        assert_eq!(h.items.len(), 2);
        h.clear(5);
        h.record(Kind::File, r"C:\x\A", 4);
        assert!(h.items.is_empty());
        h.record(Kind::File, r"C:\x\A", 6);
        assert_eq!(History::decode(&h.encode()), Some(h));
    }
    #[test]
    fn repeated_focus_and_very_old_paths_do_not_dominate() {
        let mut h = History::default();
        h.record(Kind::Folder, r"C:\x", 1);
        h.record(Kind::Folder, r"C:\x", 100);
        assert_eq!(h.items.values().next().unwrap().weight, UNIT);
        assert!(h.ranked(Kind::Folder, HALF_LIFE_MS * 40, 10).is_empty());
        assert!(key(r"C:\a\..\b").is_none());
    }
    #[test]
    fn strict_and_bounded() {
        let mut h = History::default();
        for i in 1..=CAP + 5 {
            h.record(Kind::Folder, &format!("C:\\{i}"), i as u64);
        }
        assert_eq!(h.items.len(), CAP);
        assert!(History::decode(&h.encode()).is_some());
        assert!(History::decode("format=2\ncleared=0\n").is_none());
        assert!(History::decode("format=1\ncleared=0\nd\t1\t2\tbad\n").is_none());
        assert!(key(r"\\server\share").is_none());
    }
}

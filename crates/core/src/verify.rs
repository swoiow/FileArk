//! "Verify copies": after a copy rexplorer ran itself (`undo::copy_into`), each file's copy is read back and compared
//! with its source by SHA-256 (`hash`). Only what the copy engine reported as copied is compared; a file it skipped,
//! or a folder it made no copy of, is "not verified", never verified. A move is never verified (its source is gone).
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use windows::Win32::Foundation::S_OK;
use windows::Win32::UI::Shell::{
    COPYENGINE_S_COLLISIONRESOLVED,
    COPYENGINE_S_KEEP_BOTH,
    COPYENGINE_S_MERGE,
    COPYENGINE_S_YES,
};
use windows::core::HRESULT;

use crate::hash;
use crate::undo::Copied;

/// One file to compare: its source and the copy the engine made of it, or None when it made none.
#[derive(Clone, Debug, PartialEq)]
pub struct Pair {
    pub from: String,
    pub to: Option<String>,
}

/// What `run` found.
#[derive(Debug, Default, PartialEq)]
pub struct Summary {
    /// Files whose copy holds the same bytes.
    pub verified: usize,
    /// Copies (their paths) whose bytes differ from their source's.
    pub differ: Vec<String>,
    /// Copies (their paths) where the source or the copy could not be read, and why.
    pub unreadable: Vec<(String, String)>,
    /// Sources the engine made no copy of (skipped, failed, cancelled).
    pub unverified: Vec<String>,
}

/// The engine's results that mean the copy was made, under the name it reports (Keep both, a resolved collision,
/// Replace). A skip (`COPYENGINE_S_USER_IGNORED`) and the other success codes are no copy.
pub(crate) fn made(hr: HRESULT) -> bool {
    [S_OK, COPYENGINE_S_KEEP_BOTH, COPYENGINE_S_COLLISIONRESOLVED, COPYENGINE_S_YES].contains(&hr)
}

/// What to compare, from what the copy engine reported (`undo::copy_into`): (source, its copy, the engine's result).
/// Files only: a copied folder's files are reported one by one. A folder the engine made no copy of is one "not
/// verified" entry, as its files never ran. Each source once; the last report wins (a retried item).
pub fn plan(
    reported: Vec<Copied>,
    cancel: &AtomicBool,
    is_dir: impl Fn(&str) -> bool,
) -> Option<Vec<Pair>> {
    let mut out: Vec<Pair> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for (from, to, hr) in reported.into_iter().rev() {
        if cancel.load(Ordering::Relaxed) {
            return None;
        }
        // A later report (including a successfully copied folder) is the
        // authority before we inspect the source or skip its own row.
        if !seen.insert(from.to_ascii_lowercase()) {
            continue;
        }
        let to = to.filter(|_| made(hr) || hr == COPYENGINE_S_MERGE);
        let dir = to.is_some() && is_dir(&from);
        if cancel.load(Ordering::Relaxed) {
            return None;
        }
        if dir {
            continue;
        }
        out.push(Pair {
            from,
            to: to.filter(|_| made(hr)),
        });
    }
    out.reverse();
    (!cancel.load(Ordering::Relaxed)).then_some(out)
}

/// Compares every pair, reading both files; `progress(done, total)` after each. None when `cancel` was set.
pub fn run(
    pairs: &[Pair],
    cancel: &AtomicBool,
    mut progress: impl FnMut(usize, usize),
) -> Option<Summary> {
    let mut s = Summary::default();
    for (n, p) in pairs.iter().enumerate() {
        if cancel.load(Ordering::Relaxed) {
            return None;
        }
        let Some(to) = &p.to else {
            s.unverified.push(p.from.clone());
            progress(n + 1, pairs.len());
            continue;
        };
        let digest = |f: &str| hash::file(Path::new(f), u64::MAX, cancel);
        match digest(&p.from).and_then(|a| Ok((a, digest(to)?))) {
            Ok((a, b)) if a == b => s.verified += 1,
            Ok(_) => s.differ.push(to.clone()),
            Err(_) if cancel.load(Ordering::Relaxed) => {
                return None;
            }
            Err(e) => s.unreadable.push((to.clone(), e.to_string())),
        }
        if cancel.load(Ordering::Relaxed) {
            return None;
        }
        progress(n + 1, pairs.len());
    }
    (!cancel.load(Ordering::Relaxed)).then_some(s)
}

#[cfg(test)]
#[path = "verify_tests.rs"]
mod tests;

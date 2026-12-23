//! One ordinary directory tab per window. The adapter prefers the Shell's
//! PIDL identity; lexical keys only cover unambiguous absolute path spellings.
//! No filesystem probes, no case folding of case-sensitive path components.

fn namespace_key(name: &str) -> Option<String> {
    let n = name.to_ascii_lowercase();
    let n = n.strip_prefix("shell:").unwrap_or(&n);
    match n {
        "mycomputerfolder" | "::{20d04fe0-3aea-1069-a2d8-08002b30309d}" => {
            Some("::{20d04fe0-3aea-1069-a2d8-08002b30309d}".into())
        }
        "desktop" | "::{b4bfcc3a-db2c-424c-bffb-7fe99a87c641}" => {
            Some("::{b4bfcc3a-db2c-424c-bffb-7fe99a87c641}".into())
        }
        "::{f874310e-b6b7-47dc-bc84-b9e6b38f5903}" => Some(n.into()),
        _ => None,
    }
}

/// A fast, conservative identity, not a file-ID alias resolver. Directory
/// components keep their case (Windows supports case-sensitive directories).
/// Ambiguous names are resolved by the existing navigation worker instead.
pub(crate) fn directory_key(name: &str) -> Option<String> {
    if let Some(root) = namespace_key(name) {
        return Some(root);
    }
    let b = name.as_bytes();
    let drive =
        b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && matches!(b[2], b'\\' | b'/');
    let unc =
        name.starts_with("\\\\") && !name.starts_with("\\\\?\\") && !name.starts_with("\\\\.\\");
    if !drive && !unc {
        return None;
    }
    let mut n = name.replace('/', "\\");
    if drive {
        n[..1].make_ascii_lowercase();
        while n.len() > 3 && n.ends_with('\\') {
            n.pop();
        }
    } else {
        while n.len() > 2 && n.ends_with('\\') {
            n.pop();
        }
        if n[2..].split('\\').take(2).filter(|p| !p.is_empty()).count() != 2 {
            return None;
        }
    }
    // Do not merge relative components, trailing dots or spaces, or device
    // aliases until the Shell has established identity.
    let path = if drive { &n[3..] } else { &n[2..] };
    if !path.is_empty()
        && path.split('\\').any(|p| {
            p.is_empty()
                || p.ends_with(['.', ' '])
                || p.to_ascii_lowercase().ends_with(".rar")
                || p.contains([':', '*', '?', '"', '<', '>', '|'])
        })
    {
        return None;
    }
    Some(n)
}

pub(crate) fn same_directory(a: &str, b: &str) -> bool {
    directory_key(a).is_some_and(|key| directory_key(b).as_ref() == Some(&key))
}

/// Claims are measurements from the adapter, not guesses about source kind.
/// A committed folder always outranks a speculative pending alias. A departing
/// committed source remains owned until the next navigation commits.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Claim {
    pub current: bool,
    pub pending: bool,
    pub departing: bool,
}

pub(crate) fn choose_owner(
    claims: impl IntoIterator<Item = Claim>,
    exclude: Option<usize>,
) -> Option<(usize, bool)> {
    let mut pending = None;
    for (i, claim) in claims.into_iter().enumerate() {
        if exclude == Some(i) {
            continue;
        }
        if claim.current {
            return Some((i, claim.departing));
        }
        if claim.pending && pending.is_none() {
            pending = Some((i, false));
        }
    }
    pending
}

/// Saved duplicates map to the first owner. Opaque contexts are not
/// collapsed; active and split positions follow the returned route table.
pub(crate) fn restore_plan(names: Vec<String>) -> (Vec<String>, Vec<usize>) {
    let mut unique = Vec::new();
    let mut map = Vec::with_capacity(names.len());
    let mut owners = std::collections::HashMap::new();
    for name in names {
        let key = directory_key(&name);
        if let Some(i) = key.as_ref().and_then(|key| owners.get(key)).copied() {
            map.push(i);
            continue;
        }
        let i = unique.len();
        if let Some(key) = key {
            owners.insert(key, i);
        }
        unique.push(name);
        map.push(i);
    }
    (unique, map)
}

#[cfg(test)]
#[path = "tab_reuse_tests.rs"]
mod tests;

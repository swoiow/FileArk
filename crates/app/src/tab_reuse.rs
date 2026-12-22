//! Same-folder tab reuse: pure identity and merge decisions. The caller measures the
//! environment (tab names, PIDL sameness); this module only decides, so the rules are
//! testable with mock names on any machine (POLICY, Measurement boundary).

/// Canonical form for identity: case and trailing separators do not matter, and the
/// `shell:` spelling of a namespace place is the same place as its `::{CLSID}` parsing
/// name. A drive root keeps its separator (`c:` and `c:\` are one folder).
///
/// This is a fast path, not the identity boundary: the caller prefers the shell's own
/// canonical parsing name and PIDL sameness (`ILIsEqual`, file-system path from
/// `SHGetNameFromIDList`). Spelling variants this normalization deliberately does not
/// fold — 8.3 short names, trailing dots/spaces, `\\?\` prefixes, junction aliases —
/// may miss a merge. That is the safe direction: a missed merge is a usability nit, a
/// wrong merge focuses a tab the user did not ask for, so never guess identity here.
pub(crate) fn normalize(name: &str) -> String {
    let mut n = name.trim_start().to_lowercase();
    if let Some(rest) = n.strip_prefix("shell:") {
        n = rest.to_string();
    }
    while n.len() > 3 && n.ends_with('\\') {
        n.pop();
    }
    if n.len() == 2 && n.ends_with(':') {
        n.push('\\');
    }
    // Root aliases fold to the CLSID parsing name the shell itself reports, so a typed
    // `shell:Desktop` matches the tab the shell named `::{B4BFCC3A-...}`.
    match n.as_str() {
        "mycomputerfolder" => "::{20d04fe0-3aea-1069-a2d8-08002b30309d}".to_string(),
        "desktop" => "::{b4bfcc3a-db2c-424c-bffb-7fe99a87c641}".to_string(),
        _ => n,
    }
}

/// Shell-namespace roots: places, not working contexts, so a duplicate tab carries no
/// state worth keeping and they merge by default. This PC, Home, Desktop.
pub(crate) fn is_namespace_root(name: &str) -> bool {
    matches!(
        normalize(name).as_str(),
        "::{20d04fe0-3aea-1069-a2d8-08002b30309d}" // This PC
            | "::{f874310e-b6b7-47dc-bc84-b9e6b38f5903}" // Home
            | "::{b4bfcc3a-db2c-424c-bffb-7fe99a87c641}" // Desktop
            | "mycomputerfolder"
            | "desktop"
    )
}

/// Whether opening `target` may focus an existing tab instead of opening a duplicate:
/// namespace roots always, ordinary folders only when the profile opts in
/// (`tab_reuse = "focus"`).
pub(crate) fn should_merge(target: &str, tab_reuse: &str) -> bool {
    is_namespace_root(target) || tab_reuse.eq_ignore_ascii_case("focus")
}

/// The first existing tab showing the same place as `target`, by canonical name.
/// PIDL sameness is the caller's measurement and is checked beside this.
pub(crate) fn find_match<'a>(
    target: &str,
    existing: impl IntoIterator<Item = &'a str>,
) -> Option<usize> {
    let want = normalize(target);
    if want.is_empty() {
        return None;
    }
    existing.into_iter().position(|name| normalize(name) == want)
}

#[cfg(test)]
#[path = "tab_reuse_tests.rs"]
mod tests;

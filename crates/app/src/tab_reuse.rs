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
mod tests {
    use super::*;

    #[test]
    fn normalize_ignores_case_separators_and_shell_spelling() {
        assert_eq!(normalize(r"C:\Users\Destiny\"), r"c:\users\destiny");
        assert_eq!(normalize("C:"), r"c:\");
        assert_eq!(normalize(r"C:\"), r"c:\");
        assert_eq!(
            normalize("shell:::{F874310E-B6B7-47DC-BC84-B9E6B38F5903}"),
            "::{f874310e-b6b7-47dc-bc84-b9e6b38f5903}"
        );
        assert_eq!(normalize(r"\\SERVER\share\"), r"\\server\share");
    }

    #[test]
    fn roots_merge_by_default_folders_only_on_opt_in() {
        assert!(should_merge(
            "::{20D04FE0-3AEA-1069-A2D8-08002B30309D}",
            "off"
        ));
        assert!(should_merge(
            "shell:::{F874310E-B6B7-47DC-BC84-B9E6B38F5903}",
            "off"
        ));
        assert!(should_merge("shell:Desktop", "off"));
        assert!(!should_merge(r"C:\Users\Destiny", "off"));
        assert!(should_merge(r"C:\Users\Destiny", "focus"));
        assert!(!should_merge(r"C:\Users\Destiny", "junk"));
    }

    #[test]
    fn find_match_uses_canonical_identity() {
        let tabs = [r"C:\a", "::{20D04FE0-3AEA-1069-A2D8-08002B30309D}", r"D:\Code"];
        assert_eq!(find_match(r"d:\code\", tabs), Some(2));
        assert_eq!(
            find_match("shell:MyComputerFolder", tabs),
            Some(1),
            "root alias folds to the CLSID"
        );
        assert_eq!(find_match(r"C:\b", tabs), None);
        assert_eq!(find_match("", tabs), None);
    }

    #[test]
    fn spelling_variants_miss_rather_than_wrongly_merge() {
        // 8.3 short name, trailing dot/space, verbatim prefix, junction alias: string
        // normalization does not fold these; only shell identity (PIDL) may merge them.
        let tabs = [r"C:\Users\Destiny", r"C:\Data"];
        assert_eq!(find_match(r"C:\Users\DESTIN~1", tabs), None);
        assert_eq!(find_match("C:\\Users\\Destiny.", tabs), None);
        assert_eq!(find_match("C:\\Users\\Destiny ", tabs), None);
        assert_eq!(find_match(r"\\?\C:\Users\Destiny", tabs), None);
        assert_eq!(find_match(r"C:\LinkToData", tabs), None);
    }
}

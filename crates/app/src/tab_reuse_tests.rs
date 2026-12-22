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

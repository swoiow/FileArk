#[test]
fn a_name_that_would_add_explorer_arguments_is_refused() {
    for bad in [
        "C:\\a\" /e,C:\\Windows",
        "C:\\a\nb",
        "ms-msdt:/id x",
        "search-ms:query=x",
        "C:\\x.cmd::$DATA",
    ] {
        assert!(super::open_in_explorer(bad).is_err(), "{bad:?}");
    }
}

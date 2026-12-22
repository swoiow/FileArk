use super::*;

fn ev(at_ms: u64, detail: &str) -> Event {
    Event {
        at_ms,
        category: "test",
        detail: detail.into(),
    }
}

#[test]
fn ring_evicts_oldest_and_tail_keeps_order() {
    let mut ring = Ring::new(3);
    for i in 0..5 {
        ring.push(ev(i, &format!("e{i}")));
    }
    assert_eq!(
        ring.tail(10),
        ["+2ms test e2", "+3ms test e3", "+4ms test e4"]
    );
    assert_eq!(ring.tail(2), ["+3ms test e3", "+4ms test e4"]);
    assert_eq!(ring.tail(0), Vec::<String>::new());
}

#[test]
fn place_redacts_paths_and_credentials() {
    assert_eq!(place(r"C:\Users\someone\Downloads"), r"fs:…\Downloads");
    assert_eq!(place(r"C:\"), r"fs:C:");
    assert_eq!(place(r"\\server\share\folder\file"), r"unc:…\share");
    assert_eq!(place("shell:MyComputerFolder"), "shell:MyComputerFolder");
    assert_eq!(
        place("::{20D04FE0-3AEA-1069-A2D8-08002B30309D}"),
        "shell:::{20D04FE0-3AEA-1069-A2D8-08002B30309D}"
    );
    assert_eq!(
        place("ftp://user:secret@host.example/pub"),
        "ftp://host.example/…"
    );
    assert_eq!(place(""), "empty");
}

use super::*;

fn rec(frn: u64, parent: u64, name: &str) -> Vec<u8> {
    let n: Vec<u8> = name.encode_utf16().flat_map(|c| c.to_le_bytes()).collect();
    let len = (60 + n.len() + 7) & !7;
    let mut b = vec![0u8; len];
    b[0..4].copy_from_slice(&(len as u32).to_le_bytes());
    b[4..6].copy_from_slice(&2u16.to_le_bytes());
    b[8..16].copy_from_slice(&frn.to_le_bytes());
    b[16..24].copy_from_slice(&parent.to_le_bytes());
    b[56..58].copy_from_slice(&(n.len() as u16).to_le_bytes());
    b[58..60].copy_from_slice(&60u16.to_le_bytes());
    b[60..60 + n.len()].copy_from_slice(&n);
    b
}

#[test]
fn parse_records_reads_hand_built_buffer() {
    let mut buf = rec(0x0003_0000_0000_000A, 5, "Users");
    buf.extend(rec(11, 0x0001_0000_0000_000A, "user"));
    let mut m = HashMap::new();
    parse_records(&buf, &mut m);
    assert_eq!(m.len(), 2);
    assert_eq!((m[&10].parent, m[&10].name.as_str()), (5, "Users"));
    assert_eq!((m[&11].parent, m[&11].name.as_str()), (10, "user"));
}

#[test]
fn path_of_resolves_chain() {
    let e = |parent, name: &str| Entry {
        parent,
        name: name.into(),
    };
    let entries = HashMap::from([
        (5, e(5, "")),
        (10, e(5, "Users")),
        (11, e(10, "user")),
        (20, e(21, "a")),
        (21, e(20, "b")),
    ]);
    let idx = VolumeIndex {
        drive: 'C',
        entries,
    };
    assert_eq!(idx.path_of(11), Some(PathBuf::from("C:\\Users\\user")));
    assert_eq!(idx.path_of(20), None);
}

#[test]
fn build_real_volume_when_elevated() {
    if !is_elevated() {
        eprintln!("skipped: not elevated");
        return;
    }
    let idx = build('C').unwrap();
    assert!(idx.len() > 10_000);
    assert!(!idx.search(&Query::parse("notepad.exe"), 5, &AtomicBool::new(false)).is_empty());
}

#[test]
fn search_stops_when_cancelled() {
    let entries = HashMap::from([
        (
            5,
            Entry {
                parent: 5,
                name: String::new(),
            },
        ),
        (
            10,
            Entry {
                parent: 5,
                name: "a".into(),
            },
        ),
    ]);
    let idx = VolumeIndex {
        drive: 'C',
        entries,
    };
    let a = Query::parse("A");
    assert_eq!(
        idx.search(&a, 5, &AtomicBool::new(false)),
        vec![PathBuf::from("C:\\a")]
    );
    assert!(idx.search(&a, 5, &AtomicBool::new(true)).is_empty());
}

#[test]
fn search_takes_wildcards_and_operators() {
    let e = |name: &str| Entry {
        parent: 5,
        name: name.into(),
    };
    let entries =
        HashMap::from([(5, e("")), (10, e("a.txt")), (11, e("b.pdf")), (12, e("c.txt.bak"))]);
    let idx = VolumeIndex {
        drive: 'C',
        entries,
    };
    let found = |q: &str| {
        let mut v = idx.search(&Query::parse(q), 9, &AtomicBool::new(false));
        v.sort();
        v
    };
    assert_eq!(found("*.txt"), [PathBuf::from("C:\\a.txt")]);
    assert_eq!(
        found("*.txt OR *.pdf"),
        [PathBuf::from("C:\\a.txt"), PathBuf::from("C:\\b.pdf")]
    );
    assert_eq!(found("txt -bak"), [PathBuf::from("C:\\a.txt")]);
}

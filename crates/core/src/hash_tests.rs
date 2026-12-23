use super::*;
use crate::update::sha256;

fn temp(tag: &str) -> std::path::PathBuf {
    std::env::temp_dir().join(format!("rexplorer-hash-{tag}-{}", std::process::id()))
}

#[test]
fn hash_files_against_known_vectors() {
    let dir = temp("files");
    std::fs::create_dir_all(&dir).unwrap();
    let (empty, abc, big) = (dir.join("empty"), dir.join("abc"), dir.join("big"));
    std::fs::write(&empty, b"").unwrap();
    std::fs::write(&abc, b"abcdef").unwrap();
    // One million 'a' (FIPS 180-2's long vector), then enough to need three read blocks.
    let mut data = vec![b'a'; 1_000_000];
    data.extend(vec![b'b'; 2 * BLOCK]);
    std::fs::write(&big, &data).unwrap();
    let go = AtomicBool::new(false);
    let got = [
        file(&empty, u64::MAX, &go),
        file(&abc, 3, &go),
        file(&big, 1_000_000, &go),
        file(&big, u64::MAX, &go),
    ];
    let stopped = file(&big, u64::MAX, &AtomicBool::new(true));
    let gone = file(&dir.join("missing"), u64::MAX, &go);
    let folder = file(&dir, u64::MAX, &go);
    std::fs::remove_dir_all(&dir).unwrap();
    let [empty, abc, prefix, whole] = got.map(|r| hex(&r.unwrap()));
    assert_eq!(
        empty,
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
    );
    assert_eq!(
        abc, "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
        "the first 3 bytes"
    );
    assert_eq!(
        prefix, "cdc76e5c9914fb9281a1c7e284d73e67f1809a48a497200e046d39ccc7112cd0",
        "a prefix that ends inside a block"
    );
    assert_eq!(
        whole,
        hex(&sha256(&data).unwrap()),
        "the whole file, block by block"
    );
    assert_eq!(stopped.unwrap_err().kind(), io::ErrorKind::Interrupted);
    assert_eq!(gone.unwrap_err().kind(), io::ErrorKind::NotFound);
    assert!(folder.is_err(), "a folder is no file");
}

#[test]
fn hash_of_a_locked_file_is_an_error_and_others_keep_the_file() {
    let dir = temp("locked");
    std::fs::create_dir_all(&dir).unwrap();
    let p = dir.join("locked.txt");
    std::fs::write(&p, b"x").unwrap();
    // Opened with no sharing at all: our shared read is refused.
    let held = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .share_mode(0)
        .open(&p)
        .unwrap();
    let locked = file(&p, u64::MAX, &AtomicBool::new(false));
    drop(held);
    // Our own sharing: the file renames while it is open.
    let f = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ.0 | FILE_SHARE_WRITE.0 | FILE_SHARE_DELETE.0)
        .open(&p)
        .unwrap();
    let renamed = std::fs::rename(&p, dir.join("b.txt")).is_ok();
    drop(f);
    std::fs::remove_dir_all(&dir).unwrap();
    assert!(locked.is_err());
    assert!(renamed);
}

#[test]
fn hash_error_keeps_the_kind_and_text() {
    let e = HashError::from(io::Error::new(io::ErrorKind::Interrupted, "stopped"));
    assert_eq!(e.kind(), io::ErrorKind::Interrupted);
    assert_eq!(e.to_string(), "stopped");
}

#[test]
fn a_live_predicate_stops_hashing_between_blocks() {
    // A multi-block file must not finish once the callback retires its generation.
    // No scheduler, timeout, or concurrent write is needed to make cancellation deterministic.
    let dir = temp("predicate-cancel");
    std::fs::create_dir_all(&dir).unwrap();
    let p = dir.join("big");
    std::fs::File::create(&p).unwrap().set_len(4 * BLOCK as u64).unwrap();
    let f = open(&p).unwrap();
    let checkpoints = std::cell::Cell::new(0usize);
    let stopped = read_cancellable(&f, u64::MAX, &|| {
        checkpoints.set(checkpoints.get() + 1);
        checkpoints.get() == 3
    });
    drop(f);
    std::fs::remove_dir_all(&dir).unwrap();
    assert_eq!(stopped.unwrap_err().kind(), io::ErrorKind::Interrupted);
    assert_eq!(checkpoints.get(), 3, "the next block sees retirement");
}

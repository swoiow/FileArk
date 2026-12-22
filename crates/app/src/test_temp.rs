//! Exclusive, test-owned filesystem fixtures. Never reuse a directory merely
//! because its name or process ID matches: parallel tests may own that path.

use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT: AtomicU64 = AtomicU64::new(0);

pub(crate) struct TestDir(PathBuf);

impl TestDir {
    pub(crate) fn new_in(parent: &Path, label: &str) -> io::Result<Self> {
        loop {
            let n = NEXT.fetch_add(1, Ordering::Relaxed);
            let path = parent.join(format!("rexplorer-{label}-{}-{n}", std::process::id()));
            // Atomic reservation, including across different processes and PID reuse.
            match std::fs::create_dir(&path) {
                Ok(()) => return Ok(Self(path)),
                Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e),
            }
        }
    }

    pub(crate) fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TestDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn same_label_parallel_fixtures_cannot_delete_each_others_files() {
    let parent = std::env::temp_dir();
    let (a, b) = std::thread::scope(|s| {
        let left = s.spawn(|| TestDir::new_in(&parent, "fixture-isolation").unwrap());
        let right = s.spawn(|| TestDir::new_in(&parent, "fixture-isolation").unwrap());
        (left.join().unwrap(), right.join().unwrap())
    });
    assert_ne!(a.path(), b.path());
    let a_path = a.path().to_owned();
    let b_path = b.path().to_owned();
    std::fs::write(a_path.join("needle-a.txt"), b"a").unwrap();
    std::fs::write(b_path.join("needle-b.txt"), b"b").unwrap();
    drop(a);
    assert!(!a_path.exists());
    assert_eq!(std::fs::read(b_path.join("needle-b.txt")).unwrap(), b"b");
    drop(b);
    assert!(!b_path.exists());
}

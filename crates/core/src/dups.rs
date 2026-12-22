//! Files with identical contents below a folder: listed by size, hard links counted once, then compared by the
//! SHA-256 of their first 64 KB and, where those match, of the whole file. Call it on a worker thread.
use std::collections::{HashMap, HashSet, VecDeque};
use std::os::windows::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use windows::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_HIDDEN,
    FILE_ATTRIBUTE_SYSTEM,
    FILE_ID_INFO,
    FileIdInfo,
    GetFileInformationByHandleEx,
};

use crate::hash::{self, Digest, NOT_ON_DEVICE};
use crate::search::Scope;

/// The part of a file compared before the whole of it.
pub const FIRST: u64 = 64 * 1024;

pub struct File {
    pub path: PathBuf,
    pub size: u64,
}

/// Files with the same contents, by path.
#[derive(Debug, PartialEq)]
pub struct Set {
    pub size: u64,
    pub paths: Vec<PathBuf>,
}

impl Set {
    /// What deleting all copies but one frees.
    pub fn wasted(&self) -> u64 {
        self.size * (self.paths.len() as u64).saturating_sub(1)
    }
}

/// What the walk found: the files, and the cloud files left out because their data is not on this device.
#[derive(Default)]
pub struct Listed {
    pub files: Vec<File>,
    pub cloud: usize,
}

/// The files below `root`, by the search's rules (`search::listed`): hidden files always, protected operating system
/// files only when the view shows them, hidden `C:\$...` folders only with `scope.system`. Never through a link,
/// junction or mount point (each is a name surrogate), so nothing is listed twice or from outside `root`; never into
/// archives. `progress` gets the count of files so far after each folder. Folders below that cannot be read are skipped.
pub fn list(
    root: &Path,
    scope: Scope,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(usize),
) -> std::io::Result<Listed> {
    let mut out = Listed::default();
    let mut queue = VecDeque::from([root.to_path_buf()]);
    let mut first = true;
    while let Some(dir) = queue.pop_front() {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        let entries = match std::fs::read_dir(&dir) {
            Ok(e) => e,
            Err(e) if first => return Err(e),
            Err(_) => continue,
        };
        first = false;
        for e in entries.flatten() {
            // From the directory listing itself: no file is opened.
            let (Ok(kind), Ok(m)) = (e.file_type(), e.metadata()) else {
                continue;
            };
            let attrs = m.file_attributes();
            let hidden = attrs & FILE_ATTRIBUTE_HIDDEN.0 != 0;
            if kind.is_symlink()
                || !crate::item::shows(
                    hidden,
                    hidden && attrs & FILE_ATTRIBUTE_SYSTEM.0 != 0,
                    true,
                    scope.hidden && scope.protected,
                )
            {
                continue;
            }
            let path = e.path();
            if kind.is_dir() {
                if scope.system || !hidden || !path.to_string_lossy().starts_with(r"C:\$") {
                    queue.push_back(path);
                }
            } else if attrs & NOT_ON_DEVICE != 0 {
                out.cloud += 1;
            } else {
                out.files.push(File {
                    path,
                    size: m.len(),
                });
            }
        }
        progress(out.files.len());
    }
    Ok(out)
}

/// A file's identity: its volume's serial number and its file id. Hard links to one file share it.
pub fn file_id(path: &Path) -> Option<(u64, u128)> {
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::AsRawHandle;

    use windows::Win32::Storage::FileSystem::{
        FILE_FLAG_OPEN_NO_RECALL,
        FILE_FLAG_OPEN_REPARSE_POINT,
        FILE_READ_ATTRIBUTES,
    };
    let f = std::fs::OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES.0)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0 | FILE_FLAG_OPEN_NO_RECALL.0)
        .open(path)
        .ok()?;
    let mut info = FILE_ID_INFO::default();
    let h = windows::Win32::Foundation::HANDLE(f.as_raw_handle());
    unsafe {
        GetFileInformationByHandleEx(
            h,
            FileIdInfo,
            &mut info as *mut _ as *mut _,
            size_of::<FILE_ID_INFO>() as u32,
        )
    }
    .ok()?;
    Some((
        info.VolumeSerialNumber,
        u128::from_le_bytes(info.FileId.Identifier),
    ))
}

/// How many files are read at once: an open waits on the disk and on on-access scanning (9.5 ms for a file read for
/// the first time since it was written, measured 2026-12-21) far more than on the processor.
pub fn workers() -> usize {
    std::thread::available_parallelism()
        .map_or(1, |n| n.get().saturating_sub(1))
        .clamp(1, 4)
}

/// `find` on the disk with `workers()` readers: `file_id`, and one open per file (`list` screened them; `hash::read`).
pub fn find_on_disk(
    files: Vec<File>,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(usize, usize),
    found: &mut dyn FnMut(&[Set]),
) -> Vec<Set> {
    let hash = |p: &Path, limit| hash::open(p).and_then(|f| hash::read(&f, limit, cancel)).ok();
    find(
        files,
        &mut |p| file_id(p),
        &hash,
        cancel,
        progress,
        found,
        workers(),
    )
}

/// Files read at once: enough to keep every worker busy, few enough that sets show soon.
const CHUNK: usize = 256;

/// The sets of `files` with the same contents, the most space wasted first (`Set::wasted`), paths in order. Empty
/// files and sizes that only one file has are never read. Sizes with the fewest files are read first, `CHUNK` files
/// at a time on `workers` threads; `found` gets each chunk's confirmed sets as soon as they are, and the result does
/// not depend on the order the workers finish in. Of the files `id` names the same (hard links), the first by path
/// stands for all; `id` is asked only of files whose first 64 KB matched another's (an open can cost milliseconds,
/// and most files of one size differ), so a link over 64 KB is never read whole. `hash(path, limit)` digests the first `limit`
/// bytes (`u64::MAX`: all); None, for a file gone or locked meanwhile, leaves that file out. `progress(read, to_read)`
/// follows each file read. Once `cancel` is set no file is started; the sets confirmed so far are returned, and no
/// thread outlives the call. A set found then may lack copies not read yet: every file in one was read to its end.
pub fn find(
    files: Vec<File>,
    id: &mut dyn FnMut(&Path) -> Option<(u64, u128)>,
    hash: &(dyn Fn(&Path, u64) -> Option<Digest> + Sync),
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(usize, usize),
    found: &mut dyn FnMut(&[Set]),
    workers: usize,
) -> Vec<Set> {
    let mut by_size: HashMap<u64, Vec<PathBuf>> = HashMap::new();
    for f in files.into_iter().filter(|f| f.size > 0) {
        by_size.entry(f.size).or_default().push(f.path);
    }
    let mut groups: Vec<(u64, Vec<PathBuf>)> =
        by_size.into_iter().filter(|g| g.1.len() > 1).collect();
    for (_, paths) in &mut groups {
        paths.sort();
    }
    groups.sort_by_key(|g| (g.1.len(), g.0));
    let (mut read, mut to_read) = (0, groups.iter().map(|g| g.1.len()).sum::<usize>());
    let mut sets = Vec::new();
    let mut rest = groups.into_iter().peekable();
    while rest.peek().is_some() && !cancel.load(Ordering::Relaxed) {
        let (mut chunk, mut n) = (Vec::new(), 0);
        while let Some(g) = rest.next_if(|_| n < CHUNK) {
            n += g.1.len();
            chunk.push(g);
        }
        let mut each = |paths: &[(&Path, u64)]| {
            digests(paths, hash, cancel, workers, &mut || {
                read += 1;
                progress(read, to_read);
            })
        };
        // A size within the first block is read to its end, not to `FIRST`: a file may have grown since the walk.
        let firsts = each(
            &chunk
                .iter()
                .flat_map(|g| {
                    g.1.iter().map(|p| (p.as_path(), if g.0 <= FIRST { u64::MAX } else { FIRST }))
                })
                .collect::<Vec<_>>(),
        );
        let (mut confirmed, mut whole, mut at) = (Vec::new(), Vec::new(), 0);
        for (size, paths) in chunk {
            let n = paths.len();
            for mut same in split(paths, &firsts[at..at + n]) {
                // A file whose id cannot be read stays: its contents still decide.
                let mut seen = HashSet::new();
                same.retain(|p| id(p).is_none_or(|i| seen.insert(i)));
                if same.len() > 1 {
                    if size <= FIRST {
                        confirmed.push(Set { size, paths: same })
                    } else {
                        whole.push((size, same))
                    }
                }
            }
            at += n;
        }
        to_read += whole.iter().map(|w| w.1.len()).sum::<usize>();
        let mut each = |paths: &[(&Path, u64)]| {
            digests(paths, hash, cancel, workers, &mut || {
                read += 1;
                progress(read, to_read);
            })
        };
        let alls = each(
            &whole
                .iter()
                .flat_map(|g| g.1.iter().map(|p| (p.as_path(), u64::MAX)))
                .collect::<Vec<_>>(),
        );
        at = 0;
        for (size, paths) in whole {
            let n = paths.len();
            confirmed.extend(
                split(paths, &alls[at..at + n]).into_iter().map(|paths| Set { size, paths }),
            );
            at += n;
        }
        if !confirmed.is_empty() {
            found(&confirmed);
        }
        sets.extend(confirmed);
    }
    sets.sort_by(|a, b| b.wasted().cmp(&a.wasted()).then_with(|| a.paths.cmp(&b.paths)));
    sets
}

/// `paths` (in order) with their `digests`, as the runs of two or more with one digest, in order; an unread file
/// (None) is in none.
fn split(paths: Vec<PathBuf>, digests: &[Option<Digest>]) -> Vec<Vec<PathBuf>> {
    let mut by: HashMap<Digest, usize> = HashMap::new();
    let mut out: Vec<Vec<PathBuf>> = Vec::new();
    for (p, d) in paths.into_iter().zip(digests) {
        let Some(d) = d else { continue };
        let k = *by.entry(*d).or_insert_with(|| {
            out.push(Vec::new());
            out.len() - 1
        });
        out[k].push(p);
    }
    out.retain(|v| v.len() > 1);
    out
}

/// The digests of `paths` (`hash(path, limit)`), by position, read on `workers` threads; `on_read` runs here, once
/// per file read. Files not started when `cancel` is set stay None.
fn digests(
    paths: &[(&Path, u64)],
    hash: &(dyn Fn(&Path, u64) -> Option<Digest> + Sync),
    cancel: &AtomicBool,
    workers: usize,
    on_read: &mut dyn FnMut(),
) -> Vec<Option<Digest>> {
    let mut out = vec![None; paths.len()];
    let next = AtomicUsize::new(0);
    std::thread::scope(|s| {
        let (tx, rx) = std::sync::mpsc::channel();
        for _ in 0..workers.min(paths.len()) {
            let (tx, next) = (tx.clone(), &next);
            s.spawn(move || {
                while !cancel.load(Ordering::Relaxed) {
                    let i = next.fetch_add(1, Ordering::Relaxed);
                    let Some(&(p, limit)) = paths.get(i) else {
                        break;
                    };
                    if tx.send((i, hash(p, limit))).is_err() {
                        break;
                    }
                }
            });
        }
        drop(tx);
        for (i, d) in rx {
            on_read();
            out[i] = d;
        }
    });
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Files in memory: path -> (contents, id).
    struct Disk(HashMap<PathBuf, (Vec<u8>, u128)>);

    impl Disk {
        fn new(files: &[(&str, &[u8], u128)]) -> Disk {
            Disk(files.iter().map(|(p, c, i)| (PathBuf::from(p), (c.to_vec(), *i))).collect())
        }

        fn files(&self) -> Vec<File> {
            let mut v: Vec<File> = self
                .0
                .iter()
                .map(|(p, (c, _))| File {
                    path: p.clone(),
                    size: c.len() as u64,
                })
                .collect();
            v.sort_by(|a, b| a.path.cmp(&b.path));
            v
        }
    }

    /// `find` over `disk` on `workers` threads; `gone` vanish before they are read, `stop_after` reads set the cancel.
    /// Returns the sets as path lists and every (path, limit) read; checks that `found` got each set once.
    fn run_on(
        disk: &Disk,
        gone: &[&str],
        stop_after: Option<usize>,
        workers: usize,
    ) -> (Vec<Vec<String>>, Vec<(String, u64)>) {
        let cancel = AtomicBool::new(false);
        let reads = std::sync::Mutex::new(Vec::new());
        let mut posted = Vec::new();
        let names =
            |s: &Set| s.paths.iter().map(|p| p.display().to_string()).collect::<Vec<String>>();
        let sets = find(
            disk.files(),
            &mut |p| disk.0.get(p).map(|f| (1, f.1)),
            &|p, limit| {
                let n = {
                    let mut r = reads.lock().unwrap();
                    r.push((p.display().to_string(), limit));
                    r.len()
                };
                if stop_after == Some(n) {
                    cancel.store(true, Ordering::Relaxed);
                }
                let c = disk.0.get(p).filter(|_| !gone.iter().any(|g| Path::new(g) == p))?;
                crate::update::sha256(&c.0[..c.0.len().min(limit as usize)])
            },
            &cancel,
            &mut |_, _| {},
            &mut |sets| posted.extend(sets.iter().map(names)),
            workers,
        );
        let sets: Vec<Vec<String>> = sets.iter().map(names).collect();
        posted.sort();
        let mut all = sets.clone();
        all.sort();
        assert_eq!(
            posted, all,
            "every set is posted once, as soon as it is confirmed"
        );
        (sets, reads.into_inner().unwrap())
    }

    /// `run_on` one thread, checked against four: the same sets whatever order the workers finish in.
    fn run(
        disk: &Disk,
        gone: &[&str],
        stop_after: Option<usize>,
    ) -> (Vec<Vec<String>>, Vec<(String, u64)>) {
        let serial = run_on(disk, gone, stop_after, 1);
        if stop_after.is_none() {
            assert_eq!(
                run_on(disk, gone, None, 4).0,
                serial.0,
                "parallel and serial agree"
            );
        }
        serial
    }

    fn big(fill: u8, tail: u8) -> Vec<u8> {
        let mut v = vec![fill; FIRST as usize + 10];
        *v.last_mut().unwrap() = tail;
        v
    }

    #[test]
    fn duplicates_are_grouped_by_contents_the_most_wasted_first() {
        let (a, b) = (big(1, 1), big(1, 2));
        let disk = Disk::new(&[
            (r"C:\t\x\one.txt", b"same", 1),
            (r"C:\t\one.txt", b"same", 2),
            (r"C:\t\two.txt", b"same", 3),
            // Same size, other contents.
            (r"C:\t\diff.txt", b"diff", 4),
            // Same first 64 KB, other tail: not duplicates; two copies of `a`: duplicates.
            (r"C:\t\big1", &a, 5),
            (r"C:\t\big2", &a, 6),
            (r"C:\t\big3", &b, 7),
            // Alone at their size; empty files.
            (r"C:\t\alone", b"12345", 8),
            (r"C:\t\e1", b"", 9),
            (r"C:\t\e2", b"", 10),
        ]);
        let (sets, reads) = run(&disk, &[], None);
        assert_eq!(
            sets,
            [
                vec![r"C:\t\big1", r"C:\t\big2"],
                vec![r"C:\t\one.txt", r"C:\t\two.txt", r"C:\t\x\one.txt"]
            ]
        );
        assert!(
            !reads.iter().any(|r| r.0.contains("alone") || r.0.contains(r"\e")),
            "files alone at their size and empty files are never read"
        );
        // The small files are read once, to their end; the big ones whole only after a match.
        let whole: Vec<&str> = reads
            .iter()
            .filter(|r| r.1 == u64::MAX && r.0.contains("big"))
            .map(|r| r.0.as_str())
            .collect();
        assert_eq!(whole.len(), 3, "{whole:?}");
        assert!(
            reads.iter().filter(|r| !r.0.contains("big")).all(|r| r.1 == u64::MAX),
            "{reads:?}"
        );
        assert_eq!(reads.iter().filter(|r| r.0.ends_with("one.txt")).count(), 2);
    }

    #[test]
    fn hard_links_count_once_and_a_vanished_file_is_left_out() {
        let big = big(3, 3);
        let disk = Disk::new(&[
            // Two names of one file (same id), and one real copy; over the first block, so read whole.
            (r"C:\t\a", &big, 7),
            (r"C:\t\b", &big, 7),
            (r"C:\t\c", &big, 8),
            // A link pair with nothing else: no set at all.
            (r"C:\t\l1", b"other", 9),
            (r"C:\t\l2", b"other", 9),
            // Three copies, one of which disappears before it is read.
            (r"C:\t\g1", b"gone!!", 10),
            (r"C:\t\g2", b"gone!!", 11),
            (r"C:\t\g3", b"gone!!", 12),
        ]);
        let (sets, reads) = run(&disk, &[r"C:\t\g2"], None);
        assert_eq!(
            sets,
            [vec![r"C:\t\a", r"C:\t\c"], vec![r"C:\t\g1", r"C:\t\g3"]]
        );
        assert!(
            !reads.contains(&(r"C:\t\b".to_string(), u64::MAX)),
            "a hard link is never read whole: {reads:?}"
        );
    }

    #[test]
    fn cancel_stops_reading_and_keeps_what_was_confirmed() {
        let disk = Disk::new(&[
            (r"C:\t\a1", b"aaaaaaa", 1),
            (r"C:\t\a2", b"aaaaaaa", 2),
            (r"C:\t\b1", b"bbbbbbbb", 3),
            (r"C:\t\b2", b"bbbbbbbb", 4),
        ]);
        let (all, _) = run(&disk, &[], None);
        assert_eq!(all.len(), 2);
        // Stopped at the first read: nothing more is read, no set is confirmed.
        let (none, reads) = run(&disk, &[], Some(1));
        assert!(none.is_empty());
        assert_eq!(reads.len(), 1);
        // Stopped after one size is done: its set stays.
        let (some, reads) = run(&disk, &[], Some(2));
        assert_eq!(some.len(), 1);
        assert_eq!(reads.len(), 2);
    }

    /// `find` over `disk` (sizes of three copies each) on four threads, stopped inside the read of `trigger` to its
    /// end: that read sets the cancel once the other three workers have each taken the next file in order (sizes up,
    /// then paths) and wait in their own read to the end; those reads then finish. So exactly the files up to three
    /// past `trigger` are read to the end, whatever the scheduling. Returns the sets (sorted) and every read.
    fn stopped_inside(disk: &Disk, trigger: &str) -> (Vec<Vec<String>>, Vec<(String, u64)>) {
        let limit = u64::MAX;
        use std::sync::{Condvar, Mutex};
        let (cancel, trigger) = (AtomicBool::new(false), Path::new(trigger));
        let key = |p: &Path| (disk.0[p].0.len(), p.to_path_buf());
        let (waiting, wake) = (Mutex::new(0), Condvar::new());
        // A guard against a hang if `find` changes, not a synchroniser: the gate opens on its own condition.
        let guard = std::time::Duration::from_secs(10);
        let reads = Mutex::new(Vec::new());
        let mut posted = Vec::new();
        let names =
            |s: &Set| s.paths.iter().map(|p| p.display().to_string()).collect::<Vec<String>>();
        let sets = find(
            disk.files(),
            &mut |p| disk.0.get(p).map(|f| (1, f.1)),
            &|p, l| {
                if l == limit && p == trigger {
                    let n = wake
                        .wait_timeout_while(waiting.lock().unwrap(), guard, |n| *n < 3)
                        .unwrap()
                        .0;
                    assert_eq!(*n, 3, "three workers wait past the trigger");
                    cancel.store(true, Ordering::Relaxed);
                    wake.notify_all();
                } else if l == limit && key(p) > key(trigger) {
                    let mut n = waiting.lock().unwrap();
                    *n += 1;
                    wake.notify_all();
                    let _ = wake
                        .wait_timeout_while(n, guard, |_| !cancel.load(Ordering::Relaxed))
                        .unwrap();
                }
                let c = &disk.0[p].0;
                let d = crate::update::sha256(&c[..c.len().min(l as usize)]);
                reads.lock().unwrap().push((p.display().to_string(), l));
                d
            },
            &cancel,
            &mut |_, _| {},
            &mut |sets| posted.extend(sets.iter().map(names)),
            4,
        );
        let mut sets: Vec<Vec<String>> = sets.iter().map(names).collect();
        sets.sort();
        posted.sort();
        assert_eq!(posted, sets, "every set is posted once");
        (sets, reads.into_inner().unwrap())
    }

    #[test]
    fn a_parallel_run_stopped_midway_shows_only_copies_read_to_their_end() {
        // Three copies each of sizes 1 to 8 (read once, to the end), then of the first block plus 1 to 8 (first block,
        // then whole: the stop falls in the whole pass).
        for (x, extra) in [("s", 0), ("b", FIRST as usize)] {
            let bodies: Vec<Vec<u8>> = (1..=8u8).map(|k| vec![k; extra + k as usize]).collect();
            let names: Vec<String> =
                (0..24).map(|i| format!(r"C:\t\{x}{}-{}", i / 3 + 1, i % 3)).collect();
            let disk = Disk::new(
                &names
                    .iter()
                    .enumerate()
                    .map(|(i, p)| (p.as_str(), bodies[i / 3].as_slice(), i as u128))
                    .collect::<Vec<_>>(),
            );
            // Stopped inside the second copy of size 3: what is read to the end is sizes 1 to 3 and two of the three
            // of size 4. Those two are a set (both read to their end, one digest); the third is in none.
            let (sets, reads) = stopped_inside(&disk, &format!(r"C:\t\{x}3-1"));
            let copies = |k: usize, n: usize| names[(k - 1) * 3..(k - 1) * 3 + n].to_vec();
            assert_eq!(
                sets,
                [copies(1, 3), copies(2, 3), copies(3, 3), copies(4, 2)],
                "{reads:?}"
            );
            let whole: Vec<&String> =
                reads.iter().filter(|r| r.1 == u64::MAX).map(|r| &r.0).collect();
            assert_eq!(whole.len(), 11, "{whole:?}");
            assert!(
                sets.iter().flatten().all(|p| whole.contains(&p)),
                "every copy shown was read to its end: {reads:?}"
            );
        }
    }

    #[test]
    fn a_file_grown_past_the_first_block_since_the_walk_is_read_whole() {
        // Listed at 10 bytes; by the time they are read both have the same first block and other tails.
        let disk = Disk::new(&[(r"C:\t\g1", &big(4, 1), 1), (r"C:\t\g2", &big(4, 2), 2)]);
        let files = disk
            .0
            .keys()
            .map(|p| File {
                path: p.clone(),
                size: 10,
            })
            .collect();
        let hash = |p: &Path, limit: u64| {
            disk.0
                .get(p)
                .and_then(|c| crate::update::sha256(&c.0[..c.0.len().min(limit as usize)]))
        };
        let sets = find(
            files,
            &mut |_| None,
            &hash,
            &AtomicBool::new(false),
            &mut |_, _| {},
            &mut |_| {},
            2,
        );
        assert!(sets.is_empty(), "{sets:?}");
    }

    #[test]
    fn a_walk_skips_links_cloud_less_and_protected_files_and_finds_hard_links_by_id() {
        use windows::Win32::Storage::FileSystem::SetFileAttributesW;
        let dir = std::env::temp_dir().join(format!("rexplorer-dups-walk-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        std::fs::write(dir.join("a.txt"), b"x").unwrap();
        std::fs::write(dir.join("sub").join("b.txt"), b"xy").unwrap();
        std::fs::write(dir.join("p.txt"), b"p").unwrap();
        unsafe {
            SetFileAttributesW(
                &windows::core::HSTRING::from(dir.join("p.txt").as_os_str()),
                FILE_ATTRIBUTE_HIDDEN | FILE_ATTRIBUTE_SYSTEM,
            )
        }
        .unwrap();
        std::fs::hard_link(dir.join("a.txt"), dir.join("link.txt")).unwrap();
        // Marked as a cloud file whose data is not on this PC: counted, never listed nor read.
        std::fs::write(dir.join("cloud.txt"), b"x").unwrap();
        let offline = |a| {
            unsafe {
                SetFileAttributesW(
                    &windows::core::HSTRING::from(dir.join("cloud.txt").as_os_str()),
                    a,
                )
            }
            .unwrap()
        };
        offline(windows::Win32::Storage::FileSystem::FILE_ATTRIBUTE_OFFLINE);
        // A junction back to the root: never walked (a loop otherwise). mklink /J needs no privilege.
        let junction = std::process::Command::new("cmd")
            .args(["/c", "mklink", "/J"])
            .arg(dir.join("loop"))
            .arg(&dir)
            .output()
            .is_ok_and(|o| o.status.success());
        let names = |hidden, protected| {
            let l = list(
                &dir,
                Scope {
                    hidden,
                    protected,
                    ..Scope::default()
                },
                &AtomicBool::new(false),
                &mut |_| {},
            )
            .unwrap();
            let mut n: Vec<String> = l
                .files
                .iter()
                .map(|f| f.path.strip_prefix(&dir).unwrap().display().to_string())
                .collect();
            n.sort();
            n
        };
        let got = (names(false, false), names(true, true));
        let ids = (
            file_id(&dir.join("a.txt")),
            file_id(&dir.join("link.txt")),
            file_id(&dir.join("sub").join("b.txt")),
        );
        let stopped = list(&dir, Scope::default(), &AtomicBool::new(true), &mut |_| {})
            .unwrap()
            .files
            .len();
        let cloud = (
            list(&dir, Scope::default(), &AtomicBool::new(false), &mut |_| {})
                .unwrap()
                .cloud,
            hash::file(&dir.join("cloud.txt"), u64::MAX, &AtomicBool::new(false))
                .map_err(|e| e.kind()),
        );
        offline(windows::Win32::Storage::FileSystem::FILE_ATTRIBUTE_NORMAL);
        if junction {
            let _ = std::fs::remove_dir(dir.join("loop"));
        }
        unsafe {
            SetFileAttributesW(
                &windows::core::HSTRING::from(dir.join("p.txt").as_os_str()),
                windows::Win32::Storage::FileSystem::FILE_ATTRIBUTE_NORMAL,
            )
        }
        .unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(junction, "mklink /J failed");
        assert_eq!(got.0, ["a.txt", "link.txt", r"sub\b.txt"]);
        assert_eq!(got.1, ["a.txt", "link.txt", "p.txt", r"sub\b.txt"]);
        assert!(
            ids.0.is_some() && ids.0 == ids.1 && ids.0 != ids.2,
            "{ids:?}"
        );
        assert_eq!(stopped, 0);
        assert_eq!(cloud, (1, Err(std::io::ErrorKind::Unsupported)));
    }
}

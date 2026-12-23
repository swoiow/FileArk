//! Files with identical contents below a folder: listed by size, hard links counted once, then compared by the
//! SHA-256 of their first 64 KB and, where those match, of the whole file. Call it on a worker thread.
use std::collections::{HashMap, HashSet, VecDeque};
use std::os::windows::ffi::OsStrExt;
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
        self.size.saturating_mul((self.paths.len() as u64).saturating_sub(1))
    }
}

/// What the walk found: the files, and the cloud files left out because their data is not on this device.
#[derive(Default)]
pub struct Listed {
    pub files: Vec<File>,
    pub cloud: usize,
    /// Directory/item metadata could not be read; the result is partial.
    pub skipped: usize,
    /// Scan stopped at the metadata admission budget.
    pub limited: bool,
}

// Conservative admission estimate, not an RSS guarantee. Charge both the
// Windows path bytes and room for per-entry collections/digest aggregation.
const SCAN_BUDGET: usize = 128 << 20;
fn path_cost(path: &Path) -> usize {
    path.as_os_str().encode_wide().count().saturating_mul(2).saturating_add(256)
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
    list_bounded(root, scope, cancel, progress, SCAN_BUDGET)
}

fn list_bounded(
    root: &Path,
    scope: Scope,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(usize),
    budget: usize,
) -> std::io::Result<Listed> {
    let mut out = Listed::default();
    let mut queue = VecDeque::from([root.to_path_buf()]);
    let mut admitted = path_cost(root);
    let mut first = true;
    'walk: while let Some(dir) = queue.pop_front() {
        admitted = admitted.saturating_sub(path_cost(&dir));
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        let entries = match std::fs::read_dir(&dir) {
            Ok(e) => e,
            Err(e) if first => return Err(e),
            Err(_) => {
                out.skipped += 1;
                continue;
            }
        };
        first = false;
        for e in entries {
            if cancel.load(Ordering::Relaxed) {
                break 'walk;
            }
            let Ok(e) = e else {
                out.skipped += 1;
                continue;
            };
            // From the directory listing itself: no file is opened.
            let (Ok(kind), Ok(m)) = (e.file_type(), e.metadata()) else {
                out.skipped += 1;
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
                    let cost = path_cost(&path);
                    if cost > budget.saturating_sub(admitted) {
                        out.limited = true;
                        break 'walk;
                    }
                    admitted += cost;
                    queue.push_back(path);
                }
            } else if attrs & NOT_ON_DEVICE != 0 {
                out.cloud += 1;
            } else {
                let cost = path_cost(&path);
                if cost > budget.saturating_sub(admitted) {
                    out.limited = true;
                    break 'walk;
                }
                admitted += cost;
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
) -> (Vec<Set>, usize) {
    let skipped = AtomicUsize::new(0);
    let hash = |p: &Path, limit| {
        let r = hash::open(p).and_then(|f| hash::read(&f, limit, cancel));
        if r.is_err() && !cancel.load(Ordering::Relaxed) {
            skipped.fetch_add(1, Ordering::Relaxed);
        }
        r.ok()
    };
    let sets = find(
        files,
        &mut |p| file_id(p),
        &hash,
        cancel,
        progress,
        found,
        workers(),
    );
    (sets, skipped.load(Ordering::Relaxed))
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
        let firsts = split_hashed(chunk, false, hash, cancel, workers, &mut || {
            read += 1;
            progress(read, to_read);
        });
        let (mut confirmed, mut whole) = (Vec::new(), Vec::new());
        for (size, mut same) in firsts {
            // A file whose id cannot be read stays: its contents still decide.
            let mut seen = HashSet::new();
            same.retain(|p| id(p).is_none_or(|i| seen.insert(i)));
            if same.len() > 1 {
                if size <= FIRST {
                    confirmed.push(Set { size, paths: same });
                } else {
                    whole.push((size, same));
                }
            }
        }
        to_read += whole.iter().map(|w| w.1.len()).sum::<usize>();
        confirmed.extend(
            split_hashed(whole, true, hash, cancel, workers, &mut || {
                read += 1;
                progress(read, to_read);
            })
            .into_iter()
            .map(|(size, paths)| Set { size, paths }),
        );
        if !confirmed.is_empty() {
            found(&confirmed);
        }
        sets.extend(confirmed);
    }
    sets.sort_by(|a, b| b.wasted().cmp(&a.wasted()).then_with(|| a.paths.cmp(&b.paths)));
    sets
}

/// Digest work is admitted in hard-bounded blocks, even when one same-size
/// group has more than CHUNK entries. Keep each source group's digest buckets
/// across blocks; splitting the grouping itself would lose duplicates.
fn split_hashed(
    groups: Vec<(u64, Vec<PathBuf>)>,
    whole: bool,
    hash: &(dyn Fn(&Path, u64) -> Option<Digest> + Sync),
    cancel: &AtomicBool,
    workers: usize,
    on_read: &mut dyn FnMut(),
) -> Vec<(u64, Vec<PathBuf>)> {
    #[derive(Default)]
    struct Buckets {
        by: HashMap<Digest, usize>,
        runs: Vec<Vec<PathBuf>>,
    }
    let mut buckets: Vec<(u64, Buckets)> =
        groups.iter().map(|(size, _)| (*size, Buckets::default())).collect();
    let mut remaining = groups.into_iter().enumerate().flat_map(|(i, (size, paths))| {
        let limit = if whole || size <= FIRST {
            u64::MAX
        } else {
            FIRST
        };
        paths.into_iter().map(move |p| (i, p, limit))
    });
    while !cancel.load(Ordering::Relaxed) {
        let block: Vec<_> = remaining.by_ref().take(CHUNK).collect();
        if block.is_empty() {
            break;
        }
        let digested = {
            let jobs: Vec<_> = block.iter().map(|(_, p, limit)| (p.as_path(), *limit)).collect();
            digests(&jobs, hash, cancel, workers, on_read)
        };
        for ((i, path, _), digest) in block.into_iter().zip(digested) {
            let Some(d) = digest else {
                continue;
            };
            let b = &mut buckets[i].1;
            let k = *b.by.entry(d).or_insert_with(|| {
                b.runs.push(Vec::new());
                b.runs.len() - 1
            });
            b.runs[k].push(path);
        }
    }
    buckets
        .into_iter()
        .flat_map(|(size, b)| b.runs.into_iter().filter(|v| v.len() > 1).map(move |v| (size, v)))
        .collect()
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
        let (tx, rx) = std::sync::mpsc::sync_channel(workers.clamp(1, 4) * 2);
        for _ in 0..workers.clamp(1, 4).min(paths.len()) {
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
#[path = "dups_tests.rs"]
mod tests;

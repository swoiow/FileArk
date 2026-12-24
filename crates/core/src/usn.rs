//! Whole-volume filename index read from the NTFS MFT via FSCTL_ENUM_USN_DATA. Needs elevation.
use std::collections::HashMap;
use std::ffi::c_void;
use std::mem::size_of;
use std::path::PathBuf;
use std::ptr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{
    CloseHandle,
    E_ABORT,
    E_FAIL,
    E_OUTOFMEMORY,
    ERROR_HANDLE_EOF,
    ERROR_RETRY,
    HANDLE,
};
use windows::Win32::Storage::FileSystem::{
    CreateFileW,
    FILE_FLAGS_AND_ATTRIBUTES,
    FILE_GENERIC_READ,
    FILE_SHARE_READ,
    FILE_SHARE_WRITE,
    OPEN_EXISTING,
};
use windows::Win32::System::IO::DeviceIoControl;
use windows::Win32::System::Ioctl::{
    FSCTL_ENUM_USN_DATA,
    FSCTL_QUERY_USN_JOURNAL,
    MFT_ENUM_DATA_V0,
    USN_JOURNAL_DATA_V0,
};
use windows::core::{HSTRING, Result};

use crate::query::Query;

const FRN_MASK: u64 = 0x0000_FFFF_FFFF_FFFF;
const ROOT_INDEX: u64 = 5;

/// Conservative admission estimate, not process working set. Includes the
/// 1 MiB I/O buffer and table growth/temporary decoding overhead.
const CACHE_BUDGET: usize = 128 << 20;
const BUILD_OVERHEAD: usize = 2 << 20;
const RECORD_OVERHEAD: usize = 192;
const FRESH_FOR: Duration = Duration::from_secs(30);
/// Existing UI timer cadence while a volume snapshot or search is live.
pub const CACHE_IDLE_MS: u32 = FRESH_FOR.as_millis() as u32;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Stamp {
    journal: u64,
    next: i64,
}

fn cancelled(cancel: &AtomicBool) -> Result<()> {
    if cancel.load(Ordering::Relaxed) {
        Err(E_ABORT.into())
    } else {
        Ok(())
    }
}

struct Entry {
    parent: u64,
    name: String,
}

/// Name/parent table of every file on one NTFS volume, keyed by masked file reference number.
pub struct VolumeIndex {
    drive: char,
    entries: HashMap<u64, Entry>,
    bytes: usize,
    stamp: Stamp,
}

/// `build` needs an elevated token.
pub use crate::elevation::is_elevated;

/// Enumerates the MFT of `drive:`. Fails with the Win32 error (access denied when not elevated).
pub fn build(drive: char) -> Result<VolumeIndex> {
    build_bounded(drive, CACHE_BUDGET, &AtomicBool::new(false))
}

fn open_volume(drive: char) -> Result<HANDLE> {
    let path = HSTRING::from(format!("\\\\.\\{drive}:"));
    unsafe {
        CreateFileW(
            &path,
            FILE_GENERIC_READ.0,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            None,
            OPEN_EXISTING,
            FILE_FLAGS_AND_ATTRIBUTES(0),
            None,
        )
    }
}

fn build_bounded(drive: char, budget: usize, cancel: &AtomicBool) -> Result<VolumeIndex> {
    cancelled(cancel)?;
    if budget < BUILD_OVERHEAD {
        return Err(E_OUTOFMEMORY.into());
    }
    let h = open_volume(drive)?;
    let result = enumerate(h, drive, budget, cancel);
    let _ = unsafe { CloseHandle(h) };
    result
}

fn journal(h: HANDLE) -> Result<Stamp> {
    let mut journal = USN_JOURNAL_DATA_V0::default();
    let mut ret = 0u32;
    unsafe {
        DeviceIoControl(
            h,
            FSCTL_QUERY_USN_JOURNAL,
            None,
            0,
            Some(&mut journal as *mut _ as *mut c_void),
            size_of::<USN_JOURNAL_DATA_V0>() as u32,
            Some(&mut ret),
            None,
        )?
    };
    Ok(Stamp {
        journal: journal.UsnJournalID,
        next: journal.NextUsn,
    })
}

fn current_stamp(drive: char) -> Result<Stamp> {
    let h = open_volume(drive)?;
    let result = journal(h);
    let _ = unsafe { CloseHandle(h) };
    result
}

fn enumerate(h: HANDLE, drive: char, budget: usize, cancel: &AtomicBool) -> Result<VolumeIndex> {
    cancelled(cancel)?;
    let stamp = journal(h)?;
    let mut med = MFT_ENUM_DATA_V0 {
        StartFileReferenceNumber: 0,
        LowUsn: 0,
        HighUsn: stamp.next,
    };
    let mut buf = vec![0u8; 1 << 20];
    let mut entries = HashMap::new();
    let mut bytes = BUILD_OVERHEAD;
    let mut ret = 0u32;
    loop {
        cancelled(cancel)?;
        let r = unsafe {
            DeviceIoControl(
                h,
                FSCTL_ENUM_USN_DATA,
                Some(&med as *const _ as *const c_void),
                size_of::<MFT_ENUM_DATA_V0>() as u32,
                Some(buf.as_mut_ptr() as *mut c_void),
                buf.len() as u32,
                Some(&mut ret),
                None,
            )
        };
        match r {
            Ok(()) => {}
            Err(e) if e.code() == ERROR_HANDLE_EOF.to_hresult() => break,
            Err(e) => return Err(e),
        }
        let n = ret as usize;
        if n < 8 || n > buf.len() {
            return Err(E_FAIL.into());
        }
        let cursor = u64::from_le_bytes(buf[..8].try_into().map_err(|_| E_FAIL)?);
        if cursor <= med.StartFileReferenceNumber {
            return Err(E_FAIL.into());
        }
        med.StartFileReferenceNumber = cursor;
        parse_records(&buf[8..n], &mut entries, &mut bytes, budget, cancel)?;
    }
    cancelled(cancel)?;
    if journal(h)? != stamp {
        return Err(ERROR_RETRY.to_hresult().into());
    }
    Ok(VolumeIndex {
        drive,
        entries,
        bytes,
        stamp,
    })
}

/// A malformed/unsupported, cancelled or over-budget enumeration is not a complete index.
fn parse_records(
    buf: &[u8],
    into: &mut HashMap<u64, Entry>,
    bytes: &mut usize,
    budget: usize,
    cancel: &AtomicBool,
) -> Result<()> {
    let mut off = 0usize;
    while off < buf.len() {
        cancelled(cancel)?;
        if buf.len() - off < 60 {
            return Err(E_FAIL.into());
        }
        let rec = &buf[off..];
        let rd = |o: usize| unsafe { ptr::read_unaligned(rec.as_ptr().add(o) as *const u64) };
        let rd32 = |o: usize| unsafe { ptr::read_unaligned(rec.as_ptr().add(o) as *const u32) };
        let rd16 = |o: usize| unsafe { ptr::read_unaligned(rec.as_ptr().add(o) as *const u16) };
        let len = rd32(0) as usize;
        if len < 60 || len > rec.len() {
            return Err(E_FAIL.into());
        }
        let (name_len, name_off) = (rd16(56) as usize, rd16(58) as usize);
        if rd16(4) != 2 || name_off < 60 || name_len % 2 != 0 || name_off + name_len > len {
            return Err(E_FAIL.into());
        }
        {
            // Charge each record even when an FRN repeats: conservative for
            // transient map allocations/old names, never credit unknown capacity.
            let cost = RECORD_OVERHEAD + name_len / 2 * 8;
            let next = bytes.checked_add(cost).filter(|&b| b <= budget).ok_or(E_OUTOFMEMORY)?;
            into.try_reserve(1).map_err(|_| E_OUTOFMEMORY)?;
            *bytes = next;
            let name: Vec<u16> = rec[name_off..name_off + name_len]
                .as_chunks::<2>()
                .0
                .iter()
                .map(|c| u16::from_le_bytes([c[0], c[1]]))
                .collect();
            into.insert(
                rd(8) & FRN_MASK,
                Entry {
                    parent: rd(16) & FRN_MASK,
                    name: String::from_utf16_lossy(&name),
                },
            );
        }
        off += len;
    }
    Ok(())
}

#[derive(Default)]
struct CacheState {
    ready: HashMap<char, (Arc<VolumeIndex>, Instant)>,
    building: bool,
}

impl CacheState {
    fn prune_expired(&mut self, now: Instant) {
        self.ready.retain(|_, (index, at)| {
            now.saturating_duration_since(*at) < FRESH_FOR || Arc::strong_count(index) > 1
        });
    }
}

/// Process-level budget shared by all drives in this cache. One builder can
/// reserve the remaining capacity; an in-flight reader pins its entry so a
/// cache eviction cannot accidentally double the budget. Concurrent misses
/// fall back to ordinary search instead of waiting on slow disk I/O.
#[derive(Default)]
pub struct IndexCache(Mutex<CacheState>);

struct BuildGuard<'a>(&'a IndexCache);

impl Drop for BuildGuard<'_> {
    fn drop(&mut self) {
        self.0.0.lock().unwrap_or_else(|e| e.into_inner()).building = false;
    }
}

impl IndexCache {
    /// Retire expired snapshots without opening a volume or building an index.
    /// The UI calls this on demand: never wait for a worker's cache lock.
    /// Keep pinned reader bytes charged until their last reader releases them.
    /// Return whether any retained/building resource still needs a later tick.
    pub fn prune_expired(&self) -> bool {
        self.prune_at(Instant::now())
    }

    fn prune_at(&self, now: Instant) -> bool {
        let mut state = match self.0.try_lock() {
            Ok(state) => state,
            Err(std::sync::TryLockError::Poisoned(e)) => e.into_inner(),
            Err(std::sync::TryLockError::WouldBlock) => return true,
        };
        state.prune_expired(now);
        state.building || !state.ready.is_empty()
    }

    /// A fresh cached snapshot or a complete newly-built index. Any error is
    /// a recoverable miss; callers must use their non-USN search path.
    pub fn get(&self, drive: char, cancel: &AtomicBool) -> Result<Arc<VolumeIndex>> {
        cancelled(cancel)?;
        let stamp = current_stamp(drive)?;
        self.get_with(drive, stamp, cancel, |budget| {
            build_bounded(drive, budget, cancel)
        })
    }

    fn get_with(
        &self,
        drive: char,
        stamp: Stamp,
        cancel: &AtomicBool,
        build: impl FnOnce(usize) -> Result<VolumeIndex>,
    ) -> Result<Arc<VolumeIndex>> {
        cancelled(cancel)?;
        let budget = {
            let mut state = self.0.lock().unwrap_or_else(|e| e.into_inner());
            // Retire old snapshots only when the cache is the sole owner.
            state.prune_expired(Instant::now());
            if let Some((index, at)) = state.ready.get(&drive) {
                if index.stamp == stamp && at.elapsed() < FRESH_FOR {
                    return Ok(index.clone());
                }
                if Arc::strong_count(index) > 1 {
                    return Err(E_FAIL.into());
                }
                state.ready.remove(&drive);
            }
            if state.building {
                return Err(E_FAIL.into());
            }
            // A miss may reclaim unused, oldest snapshots. Keep the live
            // readers' full footprint charged, including during cancellation.
            while let Some(key) = state
                .ready
                .iter()
                .filter(|(_, (index, _))| Arc::strong_count(index) == 1)
                .min_by_key(|(_, (_, at))| *at)
                .map(|(&drive, _)| drive)
            {
                state.ready.remove(&key);
            }
            let retained: usize = state.ready.values().map(|(index, _)| index.bytes).sum();
            let available = CACHE_BUDGET.saturating_sub(retained);
            if available < BUILD_OVERHEAD {
                return Err(E_OUTOFMEMORY.into());
            }
            state.building = true;
            available
        };
        let _guard = BuildGuard(self);
        let index = Arc::new(build(budget)?);
        cancelled(cancel)?;
        if index.bytes > budget {
            return Err(E_OUTOFMEMORY.into());
        }
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .ready
            .insert(drive, (index.clone(), Instant::now()));
        Ok(index)
    }
}

impl VolumeIndex {
    /// An unchanged journal watermark means the MFT snapshot was not superseded.
    pub fn is_current(&self) -> Result<bool> {
        current_stamp(self.drive).map(|stamp| stamp == self.stamp)
    }

    /// Full path of `frn`, or None when the chain is broken, cyclic or deeper than 256.
    pub fn path_of(&self, frn: u64) -> Option<PathBuf> {
        let mut parts = Vec::new();
        let mut cur = frn & FRN_MASK;
        for _ in 0..256 {
            if cur == ROOT_INDEX {
                let mut p = PathBuf::from(format!("{}:\\", self.drive));
                p.extend(parts.iter().rev());
                return Some(p);
            }
            let e = self.entries.get(&cur)?;
            parts.push(e.name.as_str());
            cur = e.parent;
        }
        None
    }

    /// Entries whose file name answers `query` (what the name does not decide read from disk); at most `limit`
    /// resolvable paths. Setting `cancel` ends the scan.
    pub fn search(&self, query: &Query, limit: usize, cancel: &AtomicBool) -> Vec<PathBuf> {
        self.paths(query, cancel).take(limit).collect()
    }

    /// Stream candidates until the caller has actually accepted its result
    /// limit. Filtering happens after the MFT, so an early candidate cap can
    /// hide eligible hits when many paths are unlisted or inaccessible.
    pub fn paths<'a>(
        &'a self,
        query: &'a Query,
        cancel: &'a AtomicBool,
    ) -> impl Iterator<Item = PathBuf> + 'a {
        self.entries
            .iter()
            .take_while(move |_| !cancel.load(Ordering::Relaxed))
            .filter_map(move |(&frn, e)| match query.name_verdict(&e.name) {
                Some(false) => None,
                Some(true) => self.path_of(frn),
                None => self.path_of(frn).filter(|p| query.path_matches(p)),
            })
    }

    /// Number of indexed entries.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

#[cfg(test)]
#[path = "usn_tests.rs"]
mod tests;

//! SHA-256 of a file through Windows' own BCrypt, for the duplicate finder (and the checksum column and folder
//! compare to come). The whole interface:
//!
//! - `file(path, limit, cancel)`: the digest of the first `limit` bytes of the file at `path` (`u64::MAX`: all of
//!   it). The file is opened for shared reading (others keep reading, writing, renaming and deleting it) and never
//!   downloaded: a cloud file that is not on this device (`NOT_ON_DEVICE`) is refused with `ErrorKind::Unsupported`,
//!   a link or a folder with `InvalidInput`. It is read in blocks of at most 1 MB and `cancel` is checked before
//!   each one (`ErrorKind::Interrupted`). A file that vanished or is locked gives the open's own error (`NotFound`,
//!   `PermissionDenied`...); nothing here panics. `Digest` is the 32 bytes.
//! - `read(&file, limit, cancel)`: the same for a file the caller opened itself with `open(path)` (shared, never
//!   recalled), saving `file`'s first open: for a caller that already knows the file is no link and has its data on
//!   this device (as `dups::list` screens). `read` still refuses one whose attributes say otherwise.
//! - `hex(&digest)`: the digest as 64 lowercase hex digits.
//!
//! A byte slice's digest is `update::sha256`.
use std::cell::RefCell;
use std::fs::File;
use std::io::{self, Read};
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use windows::Win32::Security::Cryptography::{
    BCRYPT_HASH_HANDLE,
    BCRYPT_SHA256_ALG_HANDLE,
    BCryptCreateHash,
    BCryptDestroyHash,
    BCryptFinishHash,
    BCryptHashData,
};
use windows::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_OFFLINE,
    FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS,
    FILE_ATTRIBUTE_RECALL_ON_OPEN,
    FILE_FLAG_OPEN_NO_RECALL,
    FILE_FLAG_OPEN_REPARSE_POINT,
    FILE_FLAG_SEQUENTIAL_SCAN,
    FILE_READ_ATTRIBUTES,
    FILE_SHARE_DELETE,
    FILE_SHARE_READ,
    FILE_SHARE_WRITE,
};

pub type Digest = [u8; 32];

/// Why a file could not be hashed: the open/read failure, a refusal (`Unsupported` for a cloud file not on this
/// device, `InvalidInput` for a link or folder), or the caller's cancel (`Interrupted`). `kind` and the text are
/// the wrapped `io::Error`'s own.
#[derive(Debug)]
pub struct HashError(io::Error);

impl HashError {
    pub fn kind(&self) -> io::ErrorKind {
        self.0.kind()
    }
}

impl std::fmt::Display for HashError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}

impl std::error::Error for HashError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.0)
    }
}

impl From<io::Error> for HashError {
    fn from(e: io::Error) -> HashError {
        HashError(e)
    }
}

/// What one read takes; also under BCryptHashData's u32 length.
const BLOCK: usize = 1 << 20;

/// File attributes of a cloud file whose data is not on this device: reading it would download it.
pub const NOT_ON_DEVICE: u32 = FILE_ATTRIBUTE_OFFLINE.0
    | FILE_ATTRIBUTE_RECALL_ON_OPEN.0
    | FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS.0;

/// One running hash, destroyed with it.
struct Hash(BCRYPT_HASH_HANDLE);

impl Hash {
    fn new() -> io::Result<Hash> {
        let mut h = BCRYPT_HASH_HANDLE::default();
        // The algorithm's pseudo-handle (Windows 10): no provider to open; BCrypt allocates the hash object itself.
        unsafe { BCryptCreateHash(BCRYPT_SHA256_ALG_HANDLE, &mut h, None, None, 0) }
            .ok()
            .map_err(io::Error::other)?;
        Ok(Hash(h))
    }
}

impl Drop for Hash {
    fn drop(&mut self) {
        let _ = unsafe { BCryptDestroyHash(self.0) };
    }
}

/// A cloud file away from this device, a link or a folder is not read.
fn check(m: &std::fs::Metadata) -> io::Result<()> {
    match m.file_attributes() & NOT_ON_DEVICE != 0 {
        true => Err(io::ErrorKind::Unsupported.into()),
        false if !m.is_file() => Err(io::ErrorKind::InvalidInput.into()),
        false => Ok(()),
    }
}

/// The digest of the first `limit` bytes of the file at `path`; see the module's comment.
pub fn file(path: &Path, limit: u64, cancel: &AtomicBool) -> Result<Digest, HashError> {
    file_cancellable(path, limit, &|| cancel.load(Ordering::Relaxed))
}

/// Hash a file with a caller-owned cancellation predicate, checked before any
/// open and before each read block. A generation change can therefore stop a
/// compare without a second thread or a separate cancellation token.
pub fn file_cancellable(
    path: &Path,
    limit: u64,
    stop: &dyn Fn() -> bool,
) -> Result<Digest, HashError> {
    check_stop(stop)?;
    let share = FILE_SHARE_READ.0 | FILE_SHARE_WRITE.0 | FILE_SHARE_DELETE.0;
    // The name itself first, for its attributes only: opening a cloud file for its data can already fetch it. A
    // link (`is_file` is false for one) is not followed.
    let named = std::fs::OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES.0)
        .share_mode(share)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0 | FILE_FLAG_OPEN_NO_RECALL.0)
        .open(path)?;
    check(&named.metadata()?)?;
    check_stop(stop)?;
    read_cancellable(&open(path)?, limit, stop)
}

/// `path` opened for shared reading, never recalled from the cloud (`read`'s callers open it so).
pub fn open(path: &Path) -> Result<File, HashError> {
    let share = FILE_SHARE_READ.0 | FILE_SHARE_WRITE.0 | FILE_SHARE_DELETE.0;
    std::fs::OpenOptions::new()
        .read(true)
        .share_mode(share)
        .custom_flags(FILE_FLAG_OPEN_NO_RECALL.0 | FILE_FLAG_SEQUENTIAL_SCAN.0)
        .open(path)
        .map_err(HashError::from)
}

/// The digest of the first `limit` bytes of `f`, an open file; see the module's comment.
pub fn read(f: &File, limit: u64, cancel: &AtomicBool) -> Result<Digest, HashError> {
    read_cancellable(f, limit, &|| cancel.load(Ordering::Relaxed))
}

fn check_stop(stop: &dyn Fn() -> bool) -> io::Result<()> {
    if stop() {
        Err(io::ErrorKind::Interrupted.into())
    } else {
        Ok(())
    }
}

fn read_cancellable(f: &File, limit: u64, stop: &dyn Fn() -> bool) -> Result<Digest, HashError> {
    check_stop(stop)?;
    let m = f.metadata()?;
    check(&m)?;
    let h = Hash::new()?;
    // One buffer per thread, never bigger than what is read: allocating 1 MB per small file costs more than reading
    // it. One byte over the length sees the end in the same read; a file that grew meanwhile is read on, block by block.
    thread_local!(static BUF: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) });
    let want = (m.len().min(limit).saturating_add(1)).min(BLOCK as u64) as usize;
    BUF.with_borrow_mut(|buf| -> io::Result<()> {
        if buf.len() < want {
            buf.resize(want, 0);
        }
        let buf = &mut buf[..want];
        let mut f = f.take(limit);
        loop {
            check_stop(stop)?;
            let n = match f.read(buf) {
                Ok(0) => break,
                Ok(n) => n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            };
            unsafe { BCryptHashData(h.0, &buf[..n], 0) }.ok().map_err(io::Error::other)?;
        }
        Ok(())
    })?;
    check_stop(stop)?;
    let mut out = [0u8; 32];
    unsafe { BCryptFinishHash(h.0, &mut out, 0) }.ok().map_err(io::Error::other)?;
    Ok(out)
}

/// The digest as 64 lowercase hex digits.
pub fn hex(d: &Digest) -> String {
    d.iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
#[path = "hash_tests.rs"]
mod tests;

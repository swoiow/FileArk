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
pub fn file(path: &Path, limit: u64, cancel: &AtomicBool) -> io::Result<Digest> {
    let share = FILE_SHARE_READ.0 | FILE_SHARE_WRITE.0 | FILE_SHARE_DELETE.0;
    // The name itself first, for its attributes only: opening a cloud file for its data can already fetch it. A
    // link (`is_file` is false for one) is not followed.
    let named = std::fs::OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES.0)
        .share_mode(share)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0 | FILE_FLAG_OPEN_NO_RECALL.0)
        .open(path)?;
    check(&named.metadata()?)?;
    read(&open(path)?, limit, cancel)
}

/// `path` opened for shared reading, never recalled from the cloud (`read`'s callers open it so).
pub fn open(path: &Path) -> io::Result<File> {
    let share = FILE_SHARE_READ.0 | FILE_SHARE_WRITE.0 | FILE_SHARE_DELETE.0;
    std::fs::OpenOptions::new()
        .read(true)
        .share_mode(share)
        .custom_flags(FILE_FLAG_OPEN_NO_RECALL.0 | FILE_FLAG_SEQUENTIAL_SCAN.0)
        .open(path)
}

/// The digest of the first `limit` bytes of `f`, an open file; see the module's comment.
pub fn read(f: &File, limit: u64, cancel: &AtomicBool) -> io::Result<Digest> {
    let m = f.metadata()?;
    check(&m)?;
    let h = Hash::new()?;
    // One buffer per thread, never bigger than what is read: allocating 1 MB per small file costs more than reading
    // it. One byte over the length sees the end in the same read; a file that grew meanwhile is read on, block by block.
    thread_local!(static BUF: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) });
    let want = (m.len().min(limit).saturating_add(1)).min(BLOCK as u64) as usize;
    BUF.with_borrow_mut(|buf| {
        if buf.len() < want {
            buf.resize(want, 0);
        }
        let buf = &mut buf[..want];
        let mut f = f.take(limit);
        loop {
            if cancel.load(Ordering::Relaxed) {
                return Err(io::ErrorKind::Interrupted.into());
            }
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
    let mut out = [0u8; 32];
    unsafe { BCryptFinishHash(h.0, &mut out, 0) }.ok().map_err(io::Error::other)?;
    Ok(out)
}

/// The digest as 64 lowercase hex digits.
pub fn hex(d: &Digest) -> String {
    d.iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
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
}

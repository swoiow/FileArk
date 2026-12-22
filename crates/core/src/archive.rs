//! RAR listing and extraction on top of the bundled unrar library (zip is handled by the shell).

use std::collections::HashSet;
use std::os::windows::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use unrar_ng::error::{Code, UnrarError, When};
use unrar_ng::{Archive, VolumeInfo};
use windows::Win32::Foundation::{E_FAIL, ERROR_INVALID_PASSWORD, ERROR_NOT_AUTHENTICATED};
use windows::Win32::Globalization::{CP_ACP, WideCharToMultiByte};
use windows::core::{Error, HRESULT, Result};

/// The archive needs a password and none is known for it.
pub const E_PASSWORD_MISSING: HRESULT = ERROR_NOT_AUTHENTICATED.to_hresult();
/// The password known for the archive is not its password.
pub const E_PASSWORD_WRONG: HRESULT = ERROR_INVALID_PASSWORD.to_hresult();

/// A password typed for an archive. It lives only in memory and is overwritten with zeros when dropped.
pub struct Password(Vec<u16>);

impl Password {
    /// Takes the UTF-16 text (no terminator) as it is, without a copy.
    pub fn from_wide(text: Vec<u16>) -> Password {
        Password(text)
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// The text as UTF-8 in a buffer sized once, so growing it leaves no copy behind; the caller zeroes it.
    pub fn utf8(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.0.len() * 3);
        for c in char::decode_utf16(self.0.iter().copied()) {
            out.extend_from_slice(
                c.unwrap_or(char::REPLACEMENT_CHARACTER).encode_utf8(&mut [0; 4]).as_bytes(),
            );
        }
        out
    }
}

fn wipe<T: Default>(v: &mut [T]) {
    for x in v.iter_mut() {
        // Volatile, so the compiler cannot drop the writes to memory about to be freed.
        unsafe { std::ptr::write_volatile(x, T::default()) };
    }
}

impl Drop for Password {
    fn drop(&mut self) {
        wipe(&mut self.0);
    }
}

/// Passwords typed for archives in this session, by archive path. Never written anywhere.
static PASSWORDS: Mutex<Vec<(PathBuf, Password)>> = Mutex::new(Vec::new());

fn same(a: &Path, b: &Path) -> bool {
    a.as_os_str().eq_ignore_ascii_case(b.as_os_str())
}

/// Remembers `password` for `archive` until `forget_password` (or the end of the process).
pub fn set_password(archive: &Path, password: Password) {
    let mut all = PASSWORDS.lock().unwrap_or_else(|e| e.into_inner());
    all.retain(|(a, _)| !same(a, archive));
    all.push((archive.to_path_buf(), password));
}

/// Drops (and zeroes) the password known for `archive`.
pub fn forget_password(archive: &Path) {
    PASSWORDS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .retain(|(a, _)| !same(a, archive));
}

/// Drops every password; on exit.
pub fn forget_passwords() {
    PASSWORDS.lock().unwrap_or_else(|e| e.into_inner()).clear();
}

/// Some(wrong) when `e` means `archive` needs a password: none was known, or (`wrong`) the known one was refused.
pub fn password_needed(e: &Error) -> Option<bool> {
    match e.code() {
        c if c == E_PASSWORD_MISSING => Some(false),
        c if c == E_PASSWORD_WRONG => Some(true),
        _ => None,
    }
}

/// `f` gets the archive, opened with the password known for it if any. unrar takes the password in the ANSI code
/// page (its RARSetPassword) and copies it; the bytes made here are zeroed when `f` returns.
/// shortcut: a character outside the ANSI code page cannot be passed this way (it becomes '?'); unrar's
/// UCM_NEEDPASSWORDW callback takes UTF-16 if that is ever needed.
fn with_archive<T>(archive: &Path, f: impl FnOnce(Archive) -> T) -> T {
    let all = PASSWORDS.lock().unwrap_or_else(|e| e.into_inner());
    let Some((_, pw)) = all.iter().find(|(a, _)| same(a, archive)) else {
        drop(all);
        return f(Archive::new(archive));
    };
    let mut bytes = vec![0u8; pw.0.len() * 4 + 1];
    let n = unsafe { WideCharToMultiByte(CP_ACP, 0, &pw.0, Some(&mut bytes), None, None) }.max(0)
        as usize;
    drop(all);
    let out = f(Archive::with_password(archive, &bytes[..n]));
    wipe(&mut bytes);
    out
}

/// unrar's error, with its password codes kept apart. A refused password is forgotten, so the next try asks again.
fn rar_err(archive: &Path, e: UnrarError) -> Error {
    match e.code {
        Code::MissingPassword => {
            Error::new(E_PASSWORD_MISSING, crate::i18n::tr("err.password_missing"))
        }
        Code::BadPassword => {
            forget_password(archive);
            Error::new(E_PASSWORD_WRONG, crate::i18n::tr("err.password_wrong"))
        }
        Code::EOpen if !matches!(e.when, When::Open) => {
            err(crate::i18n::tr("err.rar_volume_missing"))
        }
        _ => err(e),
    }
}

/// A set is read from its first volume: a middle one would list and extract a partial run of members.
fn first_volume(v: VolumeInfo) -> Result<()> {
    if matches!(v, VolumeInfo::Subsequent) {
        Err(err(crate::i18n::tr("err.rar_middle_volume")))
    } else {
        Ok(())
    }
}

/// Whether `archive` is solid: its members share one compressed stream, so reaching one unpacks every member before
/// it. False when it cannot be opened.
pub fn is_solid(archive: &Path) -> bool {
    with_archive(archive, |a| a.open_for_listing()).is_ok_and(|o| o.is_solid())
}

/// A member whose data stops at a missing volume is left half written by unrar: it must not stay.
fn drop_partial(dest_dir: &Path, path: &str) {
    for p in [dest_dir.join(path), dest_dir.join(usable(path))] {
        if p.symlink_metadata().is_ok_and(|m| m.is_file()) {
            let _ = std::fs::remove_file(p);
        }
    }
}

/// One archive member. `path` uses backslashes, without leading or trailing separator.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub path: String,
    pub name: String,
    /// Directory part of `path`; "" at the root.
    pub parent: String,
    pub is_dir: bool,
    pub size: u64,
    /// unrar's FileHeader does not expose the packed size, so this is always 0.
    pub packed: u64,
    pub dos_time: u32,
}

fn err(e: impl std::fmt::Display) -> Error {
    Error::new(E_FAIL, format!("{e}"))
}

/// What any member name keeps through `norm`, `split` and `escapes` (the seeded test and fuzz/'s target): no
/// slash or edge backslash, a split that joins back, and a non-escaping name that stays under the destination.
#[cfg(any(test, fuzzing))]
pub fn fuzz_check(raw: &str) {
    let dest = Path::new("C:\\dest");
    let n = norm(Path::new(raw));
    assert!(
        !n.contains('/') && !n.starts_with('\\') && !n.ends_with('\\'),
        "{raw:?} -> {n:?}"
    );
    let (dir, name) = split(&n);
    assert!(!name.contains('\\'), "{raw:?}");
    assert_eq!(
        if dir.is_empty() {
            name.to_string()
        } else {
            format!("{dir}\\{name}")
        },
        n,
        "{raw:?}"
    );
    if !escapes(&n) {
        let p = dest.join(&n);
        assert!(p.starts_with(dest), "{raw:?}: {p:?}");
        assert!(
            !p.components().any(|c| matches!(c, std::path::Component::ParentDir)),
            "{raw:?}: {p:?}"
        );
    }
}

fn norm(p: &Path) -> String {
    p.to_string_lossy().replace('/', "\\").trim_matches('\\').to_string()
}

/// An entry that could land outside the extraction directory or on a device: a drive or stream colon (Path::join
/// replaces the base with "C:x", and "a:s" writes a hidden stream); a step Windows reads as "." or ".." once it
/// strips trailing dots and spaces (".. " is ".."); a name ending in a dot or a space (Windows writes another
/// name); a DOS device name, with or without an extension (CON, com1.jpg, CONIN$).
pub(crate) fn escapes(path: &str) -> bool {
    path.contains(':')
        // A line break in a folder name would add lines to the files that list places (recent.txt).
        || path.chars().any(char::is_control)
        || path.split('\\').any(|c| c.trim_end_matches(['.', ' ']).is_empty() || c.ends_with(['.', ' ']) || is_device_name(c))
}

/// A member name unrar does not write as given, so the path checked here would not be the path written: unrar drops
/// a leading separator and a `\\server\share\` prefix (its ConvertPath), hands over at most 1023 characters of a
/// longer name, and a name that is not valid UTF-16 reads back changed. `//srv/share/x` would land on `dest\x`.
fn rewritten(raw: &Path) -> bool {
    raw.to_str()
        .is_none_or(|s| s.starts_with(['\\', '/']) || s.encode_utf16().count() >= 1023)
}

/// A DOS device name, with or without an extension (CON, com1.jpg, CONIN$): Windows opens the device, not a file.
pub(crate) fn is_device_name(c: &str) -> bool {
    const DEVICES: [&str; 8] =
        ["CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$", "CLOCK$", "KEYBD$"];
    let base = c.split('.').next().unwrap_or("").trim_end_matches(' ').to_uppercase();
    let numbered = (base.starts_with("COM") || base.starts_with("LPT"))
        && base[3..].chars().count() == 1
        && base[3..].chars().all(|d| d.is_ascii_digit() || matches!(d, '¹' | '²' | '³'));
    DEVICES.contains(&base.as_str()) || numbered
}

/// Whether `p` is a link (symbolic link, junction, any reparse point), without following it.
fn is_link(p: &Path) -> bool {
    std::fs::symlink_metadata(p).is_ok_and(|m| m.file_attributes() & 0x400 != 0)
}

/// Whether `p` is a plain file and its only name: not a link, and not a hard link sharing a file with another name.
fn single_file(p: &Path) -> bool {
    use std::os::windows::io::AsRawHandle;

    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION,
        GetFileInformationByHandle,
    };
    if is_link(p) || !p.is_file() {
        return false;
    }
    let Ok(f) = std::fs::File::open(p) else {
        return false;
    };
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    unsafe { GetFileInformationByHandle(HANDLE(f.as_raw_handle()), &mut info) }.is_ok()
        && info.nNumberOfLinks == 1
}

/// Removes the link at `p` itself, never what it points to.
fn remove_link(p: &Path) {
    if std::fs::remove_dir(p).is_err() {
        let _ = std::fs::remove_file(p);
    }
}

/// The name unrar falls back to when Windows refuses the entry's own (its MakeNameUsable): without this check
/// `report?.txt` would overwrite an existing `report_.txt`.
fn usable(path: &str) -> String {
    path.chars()
        .map(|c| {
            if matches!(c, '?' | '*' | '<' | '>' | '|' | '"') || c < ' ' {
                '_'
            } else {
                c
            }
        })
        .collect()
}

/// Best-effort Mark-of-the-Web: the archive carries a Zone.Identifier stream when it was downloaded. One on a share
/// in the Internet zone may carry none (the server decides), and what comes out of it is from there all the same.
fn inherit_motw(archive: &Path, target: &Path) {
    let stream = |p: &Path| format!("{}:Zone.Identifier", p.display());
    let mark = std::fs::read(stream(archive)).ok().or_else(|| {
        crate::com::path_zone(archive)
            .filter(|z| *z >= 3)
            .map(|_| b"[ZoneTransfer]\r\nZoneId=3\r\n".to_vec())
    });
    if let Some(z) = mark {
        let _ = std::fs::write(stream(target), z);
    }
}

fn split(path: &str) -> (&str, &str) {
    match path.rfind('\\') {
        Some(i) => (&path[..i], &path[i + 1..]),
        None => ("", path),
    }
}

pub fn is_rar(path: &Path) -> bool {
    path.extension().is_some_and(|e| e.eq_ignore_ascii_case("rar"))
}

pub fn list(archive: &Path) -> Result<Vec<Entry>> {
    let mut out: Vec<Entry> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let opened =
        with_archive(archive, |a| a.open_for_listing()).map_err(|e| rar_err(archive, e))?;
    first_volume(opened.volume_info())?;
    for h in opened {
        let h = h.map_err(|e| rar_err(archive, e))?;
        let path = norm(&h.filename);
        if path.is_empty()
            || escapes(&path)
            || rewritten(&h.filename)
            || !seen.insert(path.to_lowercase())
        {
            continue;
        }
        let (parent, name) = split(&path);
        out.push(Entry {
            parent: parent.to_string(),
            name: name.to_string(),
            path,
            is_dir: h.is_directory(),
            size: h.unpacked_size,
            packed: 0,
            dos_time: h.file_time,
        });
    }
    // Synthesize intermediate directories that have no header of their own.
    let mut extra = Vec::new();
    for e in &out {
        let mut parent = e.parent.as_str();
        while !parent.is_empty() {
            let (pp, name) = split(parent);
            if seen.insert(parent.to_lowercase()) {
                extra.push(Entry {
                    path: parent.to_string(),
                    name: name.to_string(),
                    parent: pp.to_string(),
                    is_dir: true,
                    size: 0,
                    packed: 0,
                    dos_time: 0,
                });
            }
            parent = pp;
        }
    }
    out.extend(extra);
    Ok(out)
}

pub fn children<'a>(entries: &'a [Entry], parent: &str) -> Vec<&'a Entry> {
    entries.iter().filter(|e| e.parent.eq_ignore_ascii_case(parent)).collect()
}

/// Extracts member `entry_path` (a file) under `dest_dir`, which must be new or empty, at the member's own path, and
/// returns where it landed. A member whose name `escapes`, or that unrar makes into a link (symbolic link, junction,
/// hard link), is refused: nothing of it stays.
pub fn extract(archive: &Path, entry_path: &str, dest_dir: &Path) -> Result<PathBuf> {
    let want = entry_path.replace('/', "\\");
    let want = want.trim_matches('\\');
    if escapes(want) {
        return Err(err(crate::i18n::trf(
            "err.archive_entry_missing",
            &[("name", &entry_path)],
        )));
    }
    std::fs::create_dir_all(dest_dir).map_err(err)?;
    // unrar resolves a hard-link or file-copy member's target inside dest_dir: empty, it holds nothing of the user's.
    if std::fs::read_dir(dest_dir).map_err(err)?.next().is_some() {
        return Err(err(crate::i18n::trf(
            "err.extract_not_empty",
            &[("path", &dest_dir.display())],
        )));
    }
    let fail = |e| rar_err(archive, e);
    let mut cur = with_archive(archive, |a| a.open_for_processing()).map_err(fail)?;
    first_volume(cur.volume_info())?;
    while let Some(h) = cur.read_header().map_err(fail)? {
        let path = norm(&h.entry().filename);
        if !escapes(&path)
            && !rewritten(&h.entry().filename)
            && path.eq_ignore_ascii_case(want)
            && !h.entry().is_directory()
        {
            // The base-path form: with a whole destination name unrar has no base to keep a link's target inside
            // (dll.cpp DllDestName) and resolves it against the working directory.
            h.extract_with_base(dest_dir).map_err(|e| {
                drop_partial(dest_dir, &path);
                fail(e)
            })?;
            let at = [dest_dir.join(&path), dest_dir.join(usable(&path))];
            return match at.into_iter().find(|p| p.symlink_metadata().is_ok()) {
                Some(target) if single_file(&target) => {
                    inherit_motw(archive, &target);
                    Ok(target)
                }
                made => {
                    made.iter().for_each(|p| remove_link(p));
                    Err(err(crate::i18n::tr("err.archive_link")))
                }
            };
        }
        cur = h.skip().map_err(fail)?;
    }
    Err(err(crate::i18n::trf(
        "err.archive_entry_missing",
        &[("name", &entry_path)],
    )))
}

/// The password error, if any, before anything is written: the first encrypted member is test-decrypted (nothing
/// lands on disk), so a missing or wrong password stops "Extract all" before the plain members before it are out.
fn check_password(archive: &Path) -> Result<()> {
    let fail = |e| rar_err(archive, e);
    let mut cur = with_archive(archive, |a| a.open_for_processing()).map_err(fail)?;
    first_volume(cur.volume_info())?;
    while let Some(h) = cur.read_header().map_err(fail)? {
        if h.entry().is_encrypted() && h.entry().is_file() {
            h.test().map_err(fail)?;
            return Ok(());
        }
        cur = h.skip().map_err(fail)?;
    }
    Ok(())
}

/// Extracts every member under `dest_dir`, at its own path. Never replaces a file already there, never writes a
/// member whose name `escapes`, and removes any link (symbolic link, junction, hard link) unrar creates as soon as it
/// is made, so no later member goes through it. Each one left out is counted in the error.
pub fn extract_all(archive: &Path, dest_dir: &Path) -> Result<()> {
    check_password(archive)?;
    std::fs::create_dir_all(dest_dir).map_err(err)?;
    let fail = |e| rar_err(archive, e);
    let mut cur = with_archive(archive, |a| a.open_for_processing()).map_err(fail)?;
    let mut kept = 0usize;
    while let Some(h) = cur.read_header().map_err(fail)? {
        let path = norm(&h.entry().filename);
        let refused = escapes(&path) || rewritten(&h.entry().filename);
        if refused {
            // Member names are attacker-controlled text: count the refusal, never log the name.
            crate::diag::event(
                "archive-refused",
                "member name escapes or is rewritten".into(),
            );
        }
        let file = h.entry().is_file() && !refused;
        // unrar overwrites without asking; Explorer asks, and leaving the file there is the answer that loses nothing.
        let taken = file
            && (dest_dir.join(&path).symlink_metadata().is_ok()
                || dest_dir.join(usable(&path)).symlink_metadata().is_ok());
        kept += usize::from(taken || refused);
        cur = if file && !taken {
            let next = h.extract_with_base(dest_dir).map_err(|e| {
                drop_partial(dest_dir, &path);
                fail(e)
            })?;
            let at = [dest_dir.join(&path), dest_dir.join(usable(&path))];
            let made: Vec<&PathBuf> = at.iter().filter(|p| p.symlink_metadata().is_ok()).collect();
            if made.is_empty() {
                kept += 1; // unrar skipped it without an error (a link it judged unsafe)
            } else if !made.iter().all(|p| single_file(p)) {
                // A hard link can be a second name for a file that was already in dest_dir.
                made.iter().for_each(|p| remove_link(p));
                kept += 1;
            } else {
                // Only what this call wrote ("Extract here" lands next to files that were already there), and at
                // once: a later member that fails must not leave the earlier ones without the mark.
                made.iter().for_each(|p| inherit_motw(archive, p));
            }
            next
        } else {
            h.skip().map_err(fail)?
        };
    }
    if kept > 0 {
        return Err(err(crate::i18n::trf(
            "err.extract_kept",
            &[("count", &kept)],
        )));
    }
    Ok(())
}

/// DOS date (high 16 bits) / time (low 16 bits) to SystemTime. DOS times are local time;
/// this helper interprets them as UTC. None for out-of-range fields.
pub fn dos_time_to_systemtime(dos: u32) -> Option<SystemTime> {
    let (date, time) = (dos >> 16, dos & 0xFFFF);
    let (y, m, d) = (
        1980 + (date >> 9) as i64,
        ((date >> 5) & 15) as i64,
        (date & 31) as i64,
    );
    let (h, mi, s) = (
        (time >> 11) as u64,
        ((time >> 5) & 63) as u64,
        ((time & 31) * 2) as u64,
    );
    if !(1..=12).contains(&m) || d == 0 || h > 23 || mi > 59 || s > 59 {
        return None;
    }
    // Days from civil (Howard Hinnant).
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146097 + doe - 719468;
    let secs = u64::try_from(days).ok()? * 86400 + h * 3600 + mi * 60 + s;
    Some(UNIX_EPOCH + Duration::from_secs(secs))
}

#[cfg(test)]
#[path = "archive_tests.rs"]
mod tests;

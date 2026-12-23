//! RAR listing and extraction on top of the bundled unrar library (zip is handled by the shell).

use std::collections::HashSet;
use std::fs::{File, OpenOptions};
use std::io::ErrorKind;
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Component, Path, PathBuf, Prefix};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use unrar_ng::error::{Code, UnrarError, When};
use unrar_ng::{Archive, VolumeInfo};
use windows::Win32::Globalization::{CP_ACP, WideCharToMultiByte};

/// Why an archive could not be listed or extracted. The password cases are their own variants, so the caller asks
/// for the password (again, when `PasswordWrong`) instead of showing the text; the text itself is the same either way.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ArchiveError {
    /// The archive needs a password and none is known for it.
    PasswordMissing,
    /// The password known for the archive is not its password (forgotten, so the next try asks again).
    PasswordWrong,
    /// The owner retired before the next member. Completed publications are preserved.
    Cancelled,
    /// Anything else, as the message to show.
    Failed(String),
}

impl std::fmt::Display for ArchiveError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ArchiveError::PasswordMissing => f.write_str(crate::i18n::tr("err.password_missing")),
            ArchiveError::PasswordWrong => f.write_str(crate::i18n::tr("err.password_wrong")),
            ArchiveError::Cancelled => f.write_str(crate::i18n::tr("err.archive_cancelled")),
            ArchiveError::Failed(text) => f.write_str(text),
        }
    }
}

impl std::error::Error for ArchiveError {}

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
fn rar_err(archive: &Path, e: UnrarError) -> ArchiveError {
    match e.code {
        Code::MissingPassword => ArchiveError::PasswordMissing,
        Code::BadPassword => {
            forget_password(archive);
            ArchiveError::PasswordWrong
        }
        Code::EOpen if !matches!(e.when, When::Open) => {
            err(crate::i18n::tr("err.rar_volume_missing"))
        }
        _ => err(e),
    }
}

/// A set is read from its first volume: a middle one would list and extract a partial run of members.
fn first_volume(v: VolumeInfo) -> Result<(), ArchiveError> {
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

fn err(e: impl std::fmt::Display) -> ArchiveError {
    ArchiveError::Failed(format!("{e}"))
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
#[cfg(test)]
fn is_link(p: &Path) -> bool {
    std::fs::symlink_metadata(p).is_ok_and(|m| m.file_attributes() & 0x400 != 0)
}

/// Opens an existing object itself, not the target of its final reparse point. Does not ask for DELETE sharing:
/// open directory handles retained during extraction prevent ordinary rename/delete swaps of those ancestors.
/// Calls still use paths, not relative object handles, so this is defense in depth against a concurrent writer,
/// not a sandbox for another process with the same access rights.
fn open_named(p: &Path, directory: bool) -> std::io::Result<File> {
    use windows::Win32::Storage::FileSystem::{
        FILE_FLAG_BACKUP_SEMANTICS,
        FILE_FLAG_OPEN_NO_RECALL,
        FILE_FLAG_OPEN_REPARSE_POINT,
        FILE_READ_ATTRIBUTES,
        FILE_SHARE_READ,
        FILE_SHARE_WRITE,
    };
    OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES.0)
        .share_mode(FILE_SHARE_READ.0 | FILE_SHARE_WRITE.0)
        .custom_flags(
            FILE_FLAG_OPEN_REPARSE_POINT.0
                | FILE_FLAG_OPEN_NO_RECALL.0
                | if directory {
                    FILE_FLAG_BACKUP_SEMANTICS.0
                } else {
                    0
                },
        )
        .open(p)
}

/// Walk the absolute directory path from its root, with `root` as the trust boundary. The root chain — `root`
/// itself and its ancestors — is the destination the user picked (or the temp cache root this process picked):
/// a junction, a directory symlink or a cloud-files reparse point there resolves as the user arranged it, so
/// extracting into a junction folder or a OneDrive folder works. Below the root nothing is the user's
/// arrangement: member directories and any pre-existing junction subdirectory are archive- or planter-shaped,
/// so a reparse point there fails closed, as do a non-directory, a device namespace, a parent step, or an
/// uninspectable object anywhere. A missing component may be created; create_dir_all cannot be used for that:
/// it would walk through a pre-existing junction below the root without checking. Keep every inspected
/// directory pinned until the caller completes its path-based operation. The pin on a root-chain reparse point
/// holds the link itself, not its target; swapping a target under a running extraction is the same-user race
/// this module does not claim to sandbox.
fn directory_chain(root: &Path, path: &Path, create: bool) -> Result<Vec<File>, ArchiveError> {
    let root = std::path::absolute(root).map_err(err)?;
    let absolute = std::path::absolute(path).map_err(err)?;
    // The boundary is lexical: callers build `path` by joining member names onto `root`, so the root's
    // components must be the path's first components as spelled. Anything else is not below this root.
    let trusted = root.components().count();
    let below = absolute
        .components()
        .take(trusted)
        .map(|c| c.as_os_str())
        .eq(root.components().map(|c| c.as_os_str()));
    if !below || absolute.components().count() < trusted {
        return Err(err(crate::i18n::tr("err.archive_destination")));
    }
    let mut at = PathBuf::new();
    let mut guards = Vec::new();
    for (depth, component) in absolute.components().enumerate() {
        match component {
            Component::Prefix(p) => {
                if !matches!(
                    p.kind(),
                    Prefix::Disk(_)
                        | Prefix::VerbatimDisk(_)
                        | Prefix::UNC(_, _)
                        | Prefix::VerbatimUNC(_, _)
                ) {
                    return Err(err(crate::i18n::tr("err.archive_destination")));
                }
                at.push(component.as_os_str());
                continue;
            }
            Component::RootDir | Component::Normal(_) => at.push(component.as_os_str()),
            Component::CurDir | Component::ParentDir => {
                return Err(err(crate::i18n::tr("err.archive_destination")));
            }
        }
        let normal = matches!(component, Component::Normal(_));
        if normal
            && component
                .as_os_str()
                .to_str()
                .is_none_or(|s| escapes(s) || !crate::item::is_file_name(s))
        {
            return Err(err(crate::i18n::tr("err.archive_destination")));
        }
        let file = match open_named(&at, true) {
            Err(e) if create && normal && e.kind() == ErrorKind::NotFound => {
                match std::fs::create_dir(&at) {
                    Ok(()) => {}
                    Err(e) if e.kind() == ErrorKind::AlreadyExists => {}
                    Err(e) => return Err(err(e)),
                }
                open_named(&at, true).map_err(err)?
            }
            opened => opened.map_err(err)?,
        };
        let m = file.metadata().map_err(err)?;
        // Reparse points resolve only on the root chain (depth < trusted); below it they fail closed.
        // A root-chain link's own handle metadata need not report a directory (a junction's does not
        // reliably), so there the target decides: it must resolve to a directory. A plain component
        // anywhere, and every component below the root, must itself be a plain directory.
        let reparse = m.file_attributes() & 0x400 != 0;
        let plain_dir = m.is_dir() && !reparse;
        let root_link_dir =
            depth < trusted && reparse && std::fs::metadata(&at).is_ok_and(|t| t.is_dir());
        if !plain_dir && !root_link_dir {
            return Err(err(crate::i18n::tr("err.archive_destination")));
        }
        guards.push(file);
    }
    if guards.is_empty() {
        return Err(err(crate::i18n::tr("err.archive_destination")));
    }
    Ok(guards)
}

/// Creates `path` at or below the trusted `root` without following any reparse point below the root.
pub fn ensure_directory(root: &Path, path: &Path) -> Result<(), ArchiveError> {
    directory_chain(root, path, true).map(|_| ())
}

/// Whether `p` is a plain file and its only name: not a link, and not a hard link sharing a file with another name.
/// The attribute and link checks both refer to the same non-following file handle.
fn single_file_size(p: &Path) -> Option<u64> {
    use std::os::windows::io::AsRawHandle;

    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION,
        GetFileInformationByHandle,
    };
    let f = open_named(p, false).ok()?;
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    unsafe { GetFileInformationByHandle(HANDLE(f.as_raw_handle()), &mut info) }.ok()?;
    (info.dwFileAttributes & (0x400 | 0x10) == 0 && info.nNumberOfLinks == 1)
        .then_some((u64::from(info.nFileSizeHigh) << 32) | u64::from(info.nFileSizeLow))
}

#[cfg(test)]
fn single_file(p: &Path) -> bool {
    single_file_size(p).is_some()
}

/// A cached file below the trusted `root` is usable only when every parent directory below the root is a
/// plain directory, the file itself is plain and single-linked, and the expected length matches. The root
/// chain may resolve through a junction or cloud reparse point, as in `directory_chain`. This check is also
/// used by callers that skip extraction on a cache hit.
pub fn cached_file(root: &Path, path: &Path, size: u64) -> bool {
    let Some(parent) = path.parent() else {
        return false;
    };
    let Ok(_guards) = directory_chain(root, parent, false) else {
        return false;
    };
    single_file_size(path) == Some(size)
}

/// Removes a cache or stage directory: its parent is the trusted root (the temp chain and the cache root
/// above it may resolve through reparse points), but the directory itself must be plain — a junction planted
/// at the cache root's own name is left alone, never emptied through. The standard Windows recursive remover
/// does not follow links inside it. Never use an unchecked cache path for recursive cleanup, and never for a
/// directory nested below a member path: only a direct child of a trusted root.
pub fn cleanup_directory(path: &Path) {
    let Some(parent) = path.parent().filter(|_| path.file_name().is_some()) else {
        return;
    };
    if let Ok(mut guards) = directory_chain(parent, path, false) {
        // The directory itself must be released to remove it; retain its ancestor guards.
        drop(guards.pop());
        let _ = std::fs::remove_dir_all(path);
    }
}

/// A freshly created, exclusive scratch name. Never deletes a name left by another process.
struct Stage(PathBuf, Vec<File>);

impl Stage {
    /// The stage is created in `dest_dir` (at or below the trusted `root`); the caller holds the
    /// destination's directory guards, so `dest_dir` cannot be swapped for a junction meanwhile.
    fn new(root: &Path, dest_dir: &Path) -> Result<Self, ArchiveError> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        for _ in 0..32 {
            let p = dest_dir.join(format!(
                ".fileark-extract-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            match std::fs::create_dir(&p) {
                Ok(()) => {
                    let guards = directory_chain(root, &p, false)?;
                    return Ok(Self(p, guards));
                }
                Err(e) if e.kind() == ErrorKind::AlreadyExists => {}
                Err(e) => return Err(err(e)),
            }
        }
        Err(err(crate::i18n::tr("err.archive_destination")))
    }
}

impl Drop for Stage {
    fn drop(&mut self) {
        self.1.clear();
        cleanup_directory(&self.0);
    }
}

/// The safe destination spelling of a validated member name (also the cache identity).
pub fn member_target(root: &Path, path: &str) -> Option<PathBuf> {
    let path = path.replace('/', "\\");
    (!escapes(&path) && !rewritten(Path::new(&path))).then(|| root.join(usable(&path)))
}

/// A cache name must be injective: never let a member whose name Windows rewrites share a cache key with
/// the archive's ordinary member having the rewritten spelling. Such names can be extracted explicitly only.
pub fn cache_target(root: &Path, path: &str) -> Option<PathBuf> {
    let normal = path.replace('/', "\\");
    (usable(&normal) == normal).then(|| member_target(root, path)).flatten()
}

/// A safe destination whose leaf does not yet exist. A metadata failure other than NotFound is a refusal, not
/// license to overwrite. The normalised usable name is the only fallback we accept from unrar.
fn destination(
    root: &Path,
    dest_dir: &Path,
    path: &str,
) -> Result<(PathBuf, Vec<File>), ArchiveError> {
    let target = member_target(dest_dir, path)
        .ok_or_else(|| err(crate::i18n::tr("err.archive_destination")))?;
    let parent = target.parent().ok_or_else(|| err(crate::i18n::tr("err.archive_destination")))?;
    let guards = directory_chain(root, parent, true)?;
    match std::fs::symlink_metadata(&target) {
        Err(e) if e.kind() == ErrorKind::NotFound => Ok((target, guards)),
        _ => Err(err(crate::i18n::tr("err.archive_destination"))),
    }
}

/// Publish only a verified regular single-link file; MoveFileExW with zero flags never replaces a target that
/// appeared between the check and the rename, and refuses cross-volume copying. Stage is on the target volume.
fn publish(
    archive: &Path,
    root: &Path,
    stage: &Stage,
    path: &str,
    size: u64,
    target: &Path,
) -> Result<(), ArchiveError> {
    use windows::Win32::Storage::FileSystem::{MOVE_FILE_FLAGS, MoveFileExW};
    use windows::core::HSTRING;
    let made = stage.0.join(usable(path));
    let parent = made.parent().ok_or_else(|| err(crate::i18n::tr("err.archive_link")))?;
    let _guards = directory_chain(root, parent, false)?;
    if !cached_file(root, &made, size) {
        return Err(err(crate::i18n::tr("err.archive_link")));
    }
    inherit_motw(archive, &made);
    // Canonicalize the two verified parents separately to obtain long-path-compatible Win32 spelling; never
    // canonicalize a final leaf (which could resolve a reparse target). Parents remain pinned during the rename.
    let from = std::fs::canonicalize(parent)
        .map_err(err)?
        .join(made.file_name().ok_or_else(|| err(crate::i18n::tr("err.archive_link")))?);
    let to = std::fs::canonicalize(
        target.parent().ok_or_else(|| err(crate::i18n::tr("err.archive_link")))?,
    )
    .map_err(err)?
    .join(target.file_name().ok_or_else(|| err(crate::i18n::tr("err.archive_link")))?);
    unsafe {
        MoveFileExW(
            &HSTRING::from(from.as_os_str()),
            &HSTRING::from(to.as_os_str()),
            MOVE_FILE_FLAGS(0),
        )
    }
    .map_err(err)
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

pub fn list(archive: &Path) -> Result<Vec<Entry>, ArchiveError> {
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

/// Extracts member `entry_path` (a file) under a new or empty directory, never publishing links or overwriting.
pub fn extract(archive: &Path, entry_path: &str, dest_dir: &Path) -> Result<PathBuf, ArchiveError> {
    extract_member(archive, entry_path, dest_dir, dest_dir, true)
}

/// Cache use: ordinary members may be published beside earlier members, but never replace any existing leaf.
/// `root` is the temp cache root (its chain may resolve through reparse points); `dest_dir` is this archive's
/// directory at or below it and must itself be plain, like every member directory below it.
pub fn extract_to_cache(
    archive: &Path,
    entry_path: &str,
    root: &Path,
    dest_dir: &Path,
) -> Result<PathBuf, ArchiveError> {
    if cache_target(dest_dir, entry_path).is_none() {
        return Err(err(crate::i18n::tr("err.archive_destination")));
    }
    extract_member(archive, entry_path, root, dest_dir, false)
}

fn extract_member(
    archive: &Path,
    entry_path: &str,
    root: &Path,
    dest_dir: &Path,
    empty: bool,
) -> Result<PathBuf, ArchiveError> {
    let want = entry_path.replace('/', "\\");
    let want = want.trim_matches('\\');
    if escapes(want) || rewritten(Path::new(entry_path)) {
        return Err(err(crate::i18n::trf(
            "err.archive_entry_missing",
            &[("name", &entry_path)],
        )));
    }
    let _root = directory_chain(root, dest_dir, true)?;
    if empty && std::fs::read_dir(dest_dir).map_err(err)?.next().is_some() {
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
            if h.entry().redir_type != 0 {
                return Err(err(crate::i18n::tr("err.archive_link")));
            }
            if !empty && cache_target(dest_dir, &path).is_none() {
                return Err(err(crate::i18n::tr("err.archive_destination")));
            }
            let size = h.entry().unpacked_size;
            let (target, _parents) = destination(root, dest_dir, &path)?;
            let stage = Stage::new(root, dest_dir)?;
            // Only a newly created directory is handed to unrar, never the user's extraction tree.
            h.extract_with_base(&stage.0).map_err(fail)?;
            publish(archive, root, &stage, &path, size, &target)?;
            return Ok(target);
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
fn check_password(archive: &Path, stop: &dyn Fn() -> bool) -> Result<(), ArchiveError> {
    if stop() {
        return Err(ArchiveError::Cancelled);
    }
    let fail = |e| rar_err(archive, e);
    let mut cur = with_archive(archive, |a| a.open_for_processing()).map_err(fail)?;
    first_volume(cur.volume_info())?;
    while let Some(h) = cur.read_header().map_err(fail)? {
        if stop() {
            return Err(ArchiveError::Cancelled);
        }
        if h.entry().is_encrypted() && h.entry().is_file() {
            h.test().map_err(fail)?;
            return Ok(());
        }
        cur = h.skip().map_err(fail)?;
    }
    Ok(())
}

/// Extracts every ordinary member under `dest_dir`, one fresh stage per member. No user file or reusable
/// extraction directory is handed to unrar. Refuse redirection records before extraction and publish only
/// verified regular files with a no-replace rename. Each refused/conflicting member is counted.
/// `stop` is checked only at safe member boundaries; an active unrar call is not interrupted.
pub fn extract_all(
    archive: &Path,
    dest_dir: &Path,
    stop: &dyn Fn() -> bool,
) -> Result<(), ArchiveError> {
    check_password(archive, stop)?;
    if stop() {
        return Err(ArchiveError::Cancelled);
    }
    let _root = directory_chain(dest_dir, dest_dir, true)?;
    let fail = |e| rar_err(archive, e);
    let mut cur = with_archive(archive, |a| a.open_for_processing()).map_err(fail)?;
    let mut kept = 0usize;
    while let Some(h) = cur.read_header().map_err(fail)? {
        if stop() {
            return Err(ArchiveError::Cancelled);
        }
        let path = norm(&h.entry().filename);
        let refused = escapes(&path) || rewritten(&h.entry().filename) || h.entry().redir_type != 0;
        if refused {
            // Member names are attacker-controlled text: count the refusal, never log the name.
            crate::diag::event("archive-refused", "unsafe or redirected member".into());
            kept += 1;
            cur = h.skip().map_err(fail)?;
            continue;
        }
        if !h.entry().is_file() {
            cur = h.skip().map_err(fail)?;
            continue;
        }
        let Ok((target, _parents)) = destination(dest_dir, dest_dir, &path) else {
            kept += 1;
            cur = h.skip().map_err(fail)?;
            continue;
        };
        let size = h.entry().unpacked_size;
        let stage = Stage::new(dest_dir, dest_dir)?;
        // RAII removes partial data too, including when a missing volume or password returns an error. Earlier
        // successfully published files already carry their zone mark.
        cur = h.extract_with_base(&stage.0).map_err(fail)?;
        if publish(archive, dest_dir, &stage, &path, size, &target).is_err() {
            kept += 1;
        }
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

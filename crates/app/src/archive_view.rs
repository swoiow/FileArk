//! Browsing inside a .rar file as if it were a folder: a listing model the main window renders
//! in its ListView (columns Name, Date modified, Type, Size), plus extraction helpers.
#![allow(dead_code)]

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};

use rexplorer_core::archive::{self, ArchiveError, Entry};
use rexplorer_core::com::Pidl;
use rexplorer_core::i18n::{tr, trf};
use rexplorer_core::preview;
use windows::Win32::UI::Shell::{SHParseDisplayName, SHSimpleIDListFromPath};
use windows::core::HSTRING;

/// Why an archive operation failed: the archive itself (core's `ArchiveError`, its password cases apart, so the
/// caller can ask instead of showing the text) or the file/shell step around it. Never flattened to an HRESULT:
/// the password variants stay visible until the caller that asks for the password.
#[derive(Debug)]
pub enum Error {
    Archive(ArchiveError),
    Shell(windows::core::Error),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Archive(e) => e.fmt(f),
            Error::Shell(e) => e.fmt(f),
        }
    }
}

impl std::error::Error for Error {}

impl From<ArchiveError> for Error {
    fn from(e: ArchiveError) -> Error {
        Error::Archive(e)
    }
}

impl From<windows::core::Error> for Error {
    fn from(e: windows::core::Error) -> Error {
        Error::Shell(e)
    }
}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Error {
        // As before this type existed: the shell error of the io failure, text and all.
        Error::Shell(windows::core::Error::from(e))
    }
}

pub struct ArchiveListing {
    pub archive: PathBuf,
    /// "" = root, backslashes.
    pub dir: String,
    entries: Vec<Entry>,
    /// `archive::is_solid`: no member is extracted for a thumbnail.
    pub solid: bool,
}

fn norm_dir(s: &str) -> String {
    s.replace('/', "\\").trim_matches('\\').to_string()
}

/// "C:\\a\\b.rar\\docs\\x" -> ("C:\\a\\b.rar", "docs\\x"). None if no component ends in ".rar".
pub fn split_archive_path(text: &str) -> Option<(PathBuf, String)> {
    let mut start = 0;
    for comp in text.split(['\\', '/']) {
        let end = start + comp.len();
        if comp.len() > 4 && comp.as_bytes()[comp.len() - 4..].eq_ignore_ascii_case(b".rar") {
            return Some((PathBuf::from(&text[..end]), norm_dir(&text[end..])));
        }
        start = end + 1;
    }
    None
}

pub fn open(archive: &Path, dir: &str) -> Result<ArchiveListing, ArchiveError> {
    Ok(ArchiveListing {
        archive: archive.to_path_buf(),
        dir: norm_dir(dir),
        entries: archive::list(archive)?,
        solid: archive::is_solid(archive),
    })
}

pub(crate) fn format_size(n: u64) -> String {
    const U: [&str; 4] = ["KB", "MB", "GB", "TB"];
    if n < 1024 {
        return format!("{n} B");
    }
    let mut v = n as f64 / 1024.0;
    let mut i = 0;
    while v >= 1024.0 && i < U.len() - 1 {
        v /= 1024.0;
        i += 1;
    }
    format!(
        "{} {}",
        format!("{v:.1}").replace('.', rexplorer_core::i18n::tr("num.decimal")),
        U[i]
    )
}

fn format_date(dos: u32) -> String {
    if dos == 0 || archive::dos_time_to_systemtime(dos).is_none() {
        return String::new();
    }
    let (d, t) = (dos >> 16, dos & 0xFFFF);
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}",
        1980 + (d >> 9),
        (d >> 5) & 15,
        d & 31,
        t >> 11,
        (t >> 5) & 63
    )
}

impl ArchiveListing {
    /// Directories first, then names case-insensitive.
    pub fn rows(&self) -> Vec<&Entry> {
        let mut v = archive::children(&self.entries, &self.dir);
        v.sort_by_key(|e| (!e.is_dir, e.name.to_lowercase()));
        v
    }

    pub fn enter(&mut self, name: &str) -> bool {
        let next = self
            .rows()
            .into_iter()
            .find(|e| e.is_dir && e.name.eq_ignore_ascii_case(name))
            .map(|e| e.path.clone());
        match next {
            Some(p) => {
                self.dir = p;
                true
            }
            None => false,
        }
    }

    pub fn up(&mut self) -> bool {
        if self.dir.is_empty() {
            return false;
        }
        self.dir = self.dir.rfind('\\').map_or(String::new(), |i| self.dir[..i].to_string());
        true
    }

    pub fn editing_name(&self) -> String {
        let a = self.archive.to_string_lossy();
        if self.dir.is_empty() {
            a.into_owned()
        } else {
            format!("{a}\\{}", self.dir)
        }
    }

    pub fn title(&self) -> String {
        if self.dir.is_empty() {
            self.archive
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default()
        } else {
            self.dir.rsplit('\\').next().unwrap_or("").to_string()
        }
    }

    /// 0 Name, 1 Date modified, 2 Type, 3 Size.
    pub fn detail(e: &Entry, column: usize) -> String {
        match column {
            0 => e.name.clone(),
            1 => format_date(e.dos_time),
            2 if e.is_dir => tr("col.file_folder").into(),
            2 => match Path::new(&e.name).extension() {
                Some(x) => trf(
                    "col.file_kind",
                    &[("ext", &x.to_string_lossy().to_uppercase())],
                ),
                None => tr("col.file").into(),
            },
            3 if !e.is_dir => format_size(e.size),
            _ => String::new(),
        }
    }

    /// Extracts one file under extract_dir() (cached by the archive's
    /// revision identity, `cache_key`) and returns its path.
    pub fn extract_for_open(&self, e: &Entry) -> Result<PathBuf, Error> {
        extract_into(
            &self.archive,
            e,
            &extract_dir().join(cache_key(&self.archive)),
        )
    }

    pub fn extract_all_to(&self, dest: &Path) -> Result<(), ArchiveError> {
        archive::extract_all(&self.archive, dest, &|| false)
    }

    /// `picked` rows extracted under `show_dir` for a drag out: a file as itself, a directory with every file below
    /// it. Returns the paths to offer, in `picked` order.
    /// shortcut: extracts before the drag starts, on the calling thread; a delayed-render data object (as Explorer's
    /// zip folder) if large members stall the window.
    pub fn extract_for_drag(&self, picked: &[Entry]) -> Result<Vec<PathBuf>, Error> {
        let root = show_dir(&self.archive);
        let mut out = Vec::new();
        for e in picked {
            if e.is_dir {
                let below = format!("{}\\", e.path.to_lowercase());
                for f in self
                    .entries
                    .iter()
                    .filter(|f| !f.is_dir && f.path.to_lowercase().starts_with(&below))
                {
                    extract_into(&self.archive, f, &root)?;
                }
                let dir = archive::cache_target(&root, &e.path).ok_or_else(|| {
                    Error::Archive(ArchiveError::Failed(tr("err.archive_destination").into()))
                })?;
                archive::ensure_directory(cache_root(&root), &dir)?;
                out.push(dir);
            } else {
                out.push(extract_into(&self.archive, e, &root)?);
            }
        }
        Ok(out)
    }
}

/// A per-process cache root: never trust a predictable path left by a previous process with a reused PID.
fn process_cache(prefix: &str) -> PathBuf {
    let nonce = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_nanos();
    std::env::temp_dir().join(format!("{prefix}-{}-{nonce:x}", std::process::id()))
}

pub fn extract_dir() -> PathBuf {
    static DIR: OnceLock<PathBuf> = OnceLock::new();
    DIR.get_or_init(|| process_cache("rexplorer-archive")).clone()
}

/// The trust boundary for a per-archive cache directory: the process cache root directly above it. The root
/// chain (temp folder, cache root) may resolve through a junction or cloud folder; the per-archive directory
/// and everything below it must be plain.
fn cache_root(root: &Path) -> &Path {
    root.parent().unwrap_or(root)
}

/// A cache hit requires a plain file with exactly one hard link and the expected size, under plain
/// directories below the cache root (the root chain itself may resolve through a junction or cloud folder).
pub fn cached_member(root: &Path, e: &Entry) -> Option<PathBuf> {
    let path = archive::cache_target(root, &e.path)?;
    (!e.is_dir && archive::cached_file(cache_root(root), &path, e.size)).then_some(path)
}

pub fn cleanup_dir(path: &Path) {
    archive::cleanup_directory(path);
}

/// Extracts member `e` under `root`, reusing a validated cache hit. The core stages the extraction and publishes
/// atomically without replacing any existing object. A competing extraction in this process can win the rename,
/// but a link, wrong-size file or inaccessible object is never accepted as its result.
pub fn extract_into(archive: &Path, e: &Entry, root: &Path) -> Result<PathBuf, Error> {
    if let Some(path) = cached_member(root, e) {
        return Ok(path);
    }
    match archive::extract_to_cache(archive, &e.path, cache_root(root), root) {
        Ok(p) if archive::cached_file(cache_root(root), &p, e.size) => Ok(p),
        Ok(_) => Err(Error::Archive(ArchiveError::Failed(
            tr("err.archive_destination").into(),
        ))),
        Err(e2) => cached_member(root, e).ok_or(Error::Archive(e2)),
    }
}

/// Largest member extracted to show it (thumbnail, preview pane), by its header's unpacked size.
pub const MEMBER_MAX: u64 = 32 << 20;

/// Whether member `e` may be extracted to show it: a file within MEMBER_MAX that is a picture, or (with `text`)
/// text the preview pane reads. By extension only.
pub fn showable(e: &Entry, text: bool) -> bool {
    let ext = Path::new(&e.name).extension().and_then(|x| x.to_str()).unwrap_or("");
    !e.is_dir
        && e.size <= MEMBER_MAX
        && (preview::is_image(ext) || text && preview::kind(ext) == preview::Kind::Text)
}

/// Most bytes one folder view extracts for its thumbnails: an archive of many pictures must not fill the temp folder.
pub const VIEW_MAX: u64 = 256 << 20;

/// Whether a member of `size` bytes is extracted for its thumbnail when the view has extracted `spent` already.
/// Never from a solid archive: each member would cost unpacking every member before it.
pub fn thumbnail_fits(solid: bool, spent: u64, size: u64) -> bool {
    !solid && spent.saturating_add(size) <= VIEW_MAX
}

/// Whether member `e` is under `show_dir` already, whole: showing it again extracts nothing.
pub fn shown(archive: &Path, e: &Entry) -> bool {
    cached_member(&show_dir(archive), e).is_some()
}

/// This process's folder for members extracted to show them; removed on exit.
pub fn session_dir() -> PathBuf {
    static DIR: OnceLock<PathBuf> = OnceLock::new();
    DIR.get_or_init(|| process_cache("rexplorer-show")).clone()
}

/// The archive's revision identity for every extraction cache: its path
/// plus the file's identity, size and write/creation times. A same-name,
/// same-size replacement (a new file, or rewritten in place) is another
/// revision and never hits the previous archive's cached members; the
/// member-size check in `cached_member` alone could not tell them apart.
fn cache_key(archive: &Path) -> String {
    use std::os::windows::fs::MetadataExt;
    let mut h = DefaultHasher::new();
    archive.hash(&mut h);
    if let Ok(m) = std::fs::metadata(archive) {
        m.len().hash(&mut h);
        m.last_write_time().hash(&mut h);
        m.creation_time().hash(&mut h);
    }
    rexplorer_core::dups::file_id(archive).hash(&mut h);
    format!("{:016x}", h.finish())
}

/// `archive`'s own folder under `session_dir`; removed when a tab showing it closes.
pub fn show_dir(archive: &Path) -> PathBuf {
    session_dir().join(cache_key(archive))
}

/// A PIDL for a file named like member `e` (a folder for a directory) that touches no disk: the shell gives it
/// its type's icon.
pub fn member_pidl(e: &Entry) -> Option<Pidl> {
    let path = if e.is_dir {
        std::env::temp_dir()
    } else {
        extract_dir().join(&e.name)
    };
    let p = unsafe { SHSimpleIDListFromPath(&HSTRING::from(path.as_os_str())) };
    (!p.is_null()).then(|| unsafe { Pidl::from_raw(p) })
}

/// The shell's PIDL of an existing file.
pub fn path_pidl(path: &Path) -> Option<Pidl> {
    let mut p = std::ptr::null_mut();
    unsafe { SHParseDisplayName(&HSTRING::from(path.as_os_str()), None, &mut p, 0, None) }.ok()?;
    (!p.is_null()).then(|| unsafe { Pidl::from_raw(p) })
}

#[cfg(test)]
#[path = "archive_view_tests.rs"]
mod tests;

//! Browsing inside a .rar file as if it were a folder: a listing model the main window renders
//! in its ListView (columns Name, Date modified, Type, Size), plus extraction helpers.
#![allow(dead_code)]

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use rexplorer_core::archive::{self, Entry};
use rexplorer_core::com::Pidl;
use rexplorer_core::i18n::{tr, trf};
use rexplorer_core::preview;
use windows::Win32::UI::Shell::{SHParseDisplayName, SHSimpleIDListFromPath};
use windows::core::{HSTRING, Result};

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

pub fn open(archive: &Path, dir: &str) -> Result<ArchiveListing> {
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

    /// Extracts one file under extract_dir() (cached by archive path + mtime) and returns its path.
    pub fn extract_for_open(&self, e: &Entry) -> Result<PathBuf> {
        let mtime = std::fs::metadata(&self.archive).and_then(|m| m.modified()).ok();
        let mut h = DefaultHasher::new();
        self.archive.hash(&mut h);
        mtime.hash(&mut h);
        extract_into(
            &self.archive,
            e,
            &extract_dir().join(format!("{:016x}", h.finish())),
        )
    }

    pub fn extract_all_to(&self, dest: &Path) -> Result<()> {
        archive::extract_all(&self.archive, dest)
    }

    /// `picked` rows extracted under `show_dir` for a drag out: a file as itself, a directory with every file below
    /// it. Returns the paths to offer, in `picked` order.
    /// shortcut: extracts before the drag starts, on the calling thread; a delayed-render data object (as Explorer's
    /// zip folder) if large members stall the window.
    pub fn extract_for_drag(&self, picked: &[Entry]) -> Result<Vec<PathBuf>> {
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
                let dir = root.join(&e.path);
                std::fs::create_dir_all(&dir)?;
                out.push(dir);
            } else {
                out.push(extract_into(&self.archive, e, &root)?);
            }
        }
        Ok(out)
    }
}

pub fn extract_dir() -> PathBuf {
    std::env::temp_dir().join("rexplorer-archive")
}

/// Extracts member `e` under `root` at its own directory and returns its path; a file already there with the
/// member's size is reused. `e.parent` comes from `archive::list`, which drops entries that climb out.
pub fn extract_into(archive: &Path, e: &Entry, root: &Path) -> Result<PathBuf> {
    let dest = root.join(&e.parent);
    let target = dest.join(&e.name);
    let whole = || std::fs::metadata(&target).is_ok_and(|m| m.len() == e.size);
    if whole() {
        return Ok(target);
    }
    // unrar sizes a large file in full before writing it, so a file only gets `target`'s name once whole: the size
    // check above, and other threads extracting the same member (thumbnail, preview), never see a partial one.
    static PART: AtomicU64 = AtomicU64::new(0);
    let part = dest.join(format!(
        ".part-{}-{}",
        std::process::id(),
        PART.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&part); // left by an earlier process with the same id: extract needs it empty
    let done =
        archive::extract(archive, &e.path, &part).and_then(|p| Ok(std::fs::rename(p, &target)?));
    let _ = std::fs::remove_dir_all(&part);
    match done {
        // Another thread put the same member there first and the file is in use.
        Err(_) if whole() => Ok(target),
        r => r.map(|_| target),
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
    std::fs::metadata(show_dir(archive).join(&e.parent).join(&e.name))
        .is_ok_and(|m| m.len() == e.size)
}

/// This process's folder for members extracted to show them; removed on exit.
pub fn session_dir() -> PathBuf {
    std::env::temp_dir().join(format!("rexplorer-show-{}", std::process::id()))
}

/// `archive`'s own folder under `session_dir`; removed when a tab showing it closes.
pub fn show_dir(archive: &Path) -> PathBuf {
    let mut h = DefaultHasher::new();
    archive.hash(&mut h);
    session_dir().join(format!("{:016x}", h.finish()))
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

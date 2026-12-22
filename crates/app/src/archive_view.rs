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
mod tests {
    use super::*;

    fn crc32(data: &[u8]) -> u32 {
        let mut c = !0u32;
        for &b in data {
            c ^= b as u32;
            for _ in 0..8 {
                c = if c & 1 != 0 {
                    (c >> 1) ^ 0xEDB88320
                } else {
                    c >> 1
                };
            }
        }
        !c
    }

    fn vint(mut v: u64) -> Vec<u8> {
        let mut o = Vec::new();
        loop {
            let b = (v & 0x7F) as u8;
            v >>= 7;
            if v == 0 {
                o.push(b);
                return o;
            }
            o.push(b | 0x80);
        }
    }

    fn header(body: &[u8]) -> Vec<u8> {
        let mut after = vint(body.len() as u64);
        after.extend_from_slice(body);
        let mut h = crc32(&after).to_le_bytes().to_vec();
        h.extend(after);
        h
    }

    fn fixture(dir: &Path) -> PathBuf {
        std::fs::create_dir_all(dir).unwrap();
        let name = b"docs/a.txt";
        let mut f = vec![2, 0x02];
        for v in [5, 0, 5, 0x20, 0, 0, name.len() as u64] {
            f.extend(vint(v));
        }
        f.extend_from_slice(name);
        let mut rar = vec![0x52, 0x61, 0x72, 0x21, 0x1A, 0x07, 0x01, 0x00];
        rar.extend(header(&[1, 0, 0]));
        rar.extend(header(&f));
        rar.extend_from_slice(b"hello");
        rar.extend(header(&[5, 0, 0]));
        let p = dir.join("t.rar");
        std::fs::write(&p, rar).unwrap();
        p
    }

    fn entry(name: &str, is_dir: bool, size: u64, dos_time: u32) -> Entry {
        Entry {
            path: name.into(),
            name: name.into(),
            parent: String::new(),
            is_dir,
            size,
            packed: 0,
            dos_time,
        }
    }

    #[test]
    fn split_table() {
        let s = |t: &str| split_archive_path(t).map(|(a, d)| (a.to_string_lossy().into_owned(), d));
        assert_eq!(
            s("C:\\a\\b.rar\\docs\\x"),
            Some(("C:\\a\\b.rar".into(), "docs\\x".into()))
        );
        assert_eq!(
            s("C:/a/B.RAR/docs/x/"),
            Some(("C:/a/B.RAR".into(), "docs\\x".into()))
        );
        assert_eq!(
            s("C:\\a\\b.rar"),
            Some(("C:\\a\\b.rar".into(), String::new()))
        );
        assert_eq!(s("C:\\a\\b.txt"), None);
        assert_eq!(s("C:\\a.rarx\\b"), None);
    }

    #[test]
    fn split_non_ascii_components() {
        let s = |t: &str| split_archive_path(t).map(|(a, d)| (a.to_string_lossy().into_owned(), d));
        assert_eq!(
            s("E:\\写真\\x.rar\\a"),
            Some(("E:\\写真\\x.rar".into(), "a".into()))
        );
        assert_eq!(s("E:\\写真\\b"), None);
    }

    #[test]
    fn detail_formatting() {
        let dos = ((2024 - 1980) << 25) | (3 << 21) | (5 << 16) | (14 << 11) | (30 << 5);
        let f = entry("Photo.jpg", false, 1536 * 1024, dos);
        assert_eq!(ArchiveListing::detail(&f, 0), "Photo.jpg");
        assert_eq!(ArchiveListing::detail(&f, 1), "2024-03-05 14:30");
        assert_eq!(ArchiveListing::detail(&f, 2), "JPG file");
        assert_eq!(ArchiveListing::detail(&f, 3), "1.5 MB");
        let d = entry("docs", true, 0, 0);
        assert_eq!(ArchiveListing::detail(&d, 1), "");
        assert_eq!(ArchiveListing::detail(&d, 2), "File folder");
        assert_eq!(ArchiveListing::detail(&d, 3), "");
        assert_eq!(
            ArchiveListing::detail(&entry("README", false, 10, 0), 2),
            "File"
        );
        assert_eq!(
            ArchiveListing::detail(&entry("README", false, 10, 0), 3),
            "10 B"
        );
    }

    #[test]
    fn showable_members_and_their_folder() {
        assert!(showable(&entry("a.JPG", false, 10, 0), false));
        assert!(
            !showable(&entry("a.jpg", false, MEMBER_MAX + 1, 0), false),
            "over the cap"
        );
        assert!(!showable(&entry("a.jpg", true, 0, 0), false), "a directory");
        assert!(
            !showable(&entry("a.txt", false, 10, 0), false),
            "text only for the preview"
        );
        assert!(showable(&entry("a.txt", false, 10, 0), true));
        assert!(!showable(&entry("a.exe", false, 10, 0), true));
        // A view's thumbnails stop extracting at VIEW_MAX, and a solid archive's never start.
        assert!(thumbnail_fits(false, 0, MEMBER_MAX) && thumbnail_fits(false, VIEW_MAX - 10, 10));
        assert!(
            !thumbnail_fits(false, VIEW_MAX - 9, 10),
            "past the view's budget"
        );
        assert!(!thumbnail_fits(false, u64::MAX, 10), "no overflow");
        assert!(!thumbnail_fits(true, 0, 10), "a solid archive");
        let (a, b) = (
            show_dir(Path::new("C:\\x\\a.rar")),
            show_dir(Path::new("C:\\x\\b.rar")),
        );
        assert!(a.starts_with(session_dir()) && b.starts_with(session_dir()) && a != b);
        assert_eq!(a, show_dir(Path::new("C:\\x\\a.rar")));
    }

    #[test]
    fn extract_into_reuses_and_stays_inside() {
        let dir = std::env::temp_dir().join(format!(
            "rexplorer-archive_view-into-{}",
            std::process::id()
        ));
        let rar = fixture(&dir);
        let e = open(&rar, "").unwrap().entries.iter().find(|e| !e.is_dir).cloned().unwrap();
        let root = dir.join("show");
        let p1 = extract_into(&rar, &e, &root).unwrap();
        let p2 = extract_into(&rar, &e, &root).unwrap();
        let inside = p1.starts_with(&root);
        let text = std::fs::read_to_string(&p1);
        // The member alone: its scratch folder is gone.
        let beside = p1.parent().and_then(|d| std::fs::read_dir(d).ok()).map_or(0, |d| d.count());
        let _ = std::fs::remove_dir_all(&dir);
        assert!(inside && p1 == p2);
        assert_eq!(beside, 1);
        assert_eq!(text.unwrap(), "hello");
    }

    #[test]
    fn drag_out_extracts_files_and_folders_under_the_show_dir() {
        let dir = std::env::temp_dir().join(format!(
            "rexplorer-archive_view-drag-{}",
            std::process::id()
        ));
        let rar = fixture(&dir);
        let l = open(&rar, "").unwrap();
        let docs = l.rows()[0].clone();
        let file = l.entries.iter().find(|e| !e.is_dir).cloned().unwrap();
        let paths = l.extract_for_drag(&[docs, file]);
        let root = show_dir(&rar);
        let text = paths.as_ref().ok().map(|p| {
            (
                std::fs::read_to_string(p[0].join("a.txt")).ok(),
                std::fs::read_to_string(&p[1]).ok(),
            )
        });
        let _ = std::fs::remove_dir_all(&root);
        // The app removes the per-process folder at exit; the test process must too.
        let _ = std::fs::remove_dir(session_dir());
        let _ = std::fs::remove_dir_all(&dir);
        let paths = paths.unwrap();
        assert_eq!(paths, [root.join("docs"), root.join("docs").join("a.txt")]);
        assert_eq!(text, Some((Some("hello".into()), Some("hello".into()))));
    }

    #[test]
    fn browse_and_extract() {
        let dir =
            std::env::temp_dir().join(format!("rexplorer-archive_view-{}", std::process::id()));
        let rar = fixture(&dir);
        let mut l = open(&rar, "").unwrap();
        assert_eq!(l.title(), "t.rar");
        assert_eq!(l.rows().len(), 1);
        assert!(!l.enter("nope"));
        assert!(l.enter("DOCS"));
        assert_eq!(l.title(), "docs");
        assert!(l.editing_name().ends_with("t.rar\\docs"));
        let e = l.rows()[0].clone();
        assert_eq!(e.name, "a.txt");
        let p1 = l.extract_for_open(&e).unwrap();
        let text = std::fs::read_to_string(&p1).unwrap();
        let p2 = l.extract_for_open(&e).unwrap();
        let all = dir.join("all");
        let all_ok = l.extract_all_to(&all).is_ok() && all.join("docs").join("a.txt").exists();
        assert!(l.up());
        assert!(!l.up());
        let _ = std::fs::remove_dir_all(&dir);
        if let Some(p) = p1.parent().and_then(|p| p.parent()) {
            let _ = std::fs::remove_dir_all(p);
        }
        assert_eq!(text, "hello");
        assert_eq!(p1, p2);
        assert!(all_ok);
    }
}

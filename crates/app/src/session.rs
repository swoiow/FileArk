//! Persisted session (open tabs, active tab, view, pane widths) for startup,
//! crash recovery and the --recover flag. Plain `key=value` lines.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use rexplorer_core::settings::{FORMAT, loaded_format};

#[derive(Debug, Clone, PartialEq)]
pub struct Session {
    pub tabs: Vec<String>,
    pub active: usize,
    pub view: String,
    /// The folder tree, shown instead of the sidebar.
    pub show_tree: bool,
    /// The places sidebar (when the tree is not shown).
    pub show_sidebar: bool,
    pub show_preview: bool,
    /// The details pane (never with the preview).
    pub show_details: bool,
    pub tree_width: i32,
    pub preview_width: i32,
    /// Dual pane: the saved tab the other pane shows (`split=`); None for one pane.
    pub split: Option<usize>,
    /// The focused (active) tab is in the second pane (`split_focus=second`).
    pub split_focus_second: bool,
    /// The second pane's share in thousandths (`split_ratio=`, 100 to 900).
    pub split_ratio: u16,
    /// A folder compare also reads files of equal size and time (`compare_rules=content=1`).
    pub compare_content: bool,
    /// What each folder remembers, most recent first; kept in folders.txt beside session.txt.
    /// Shared as an immutable revision: a navigation hands the Arc to its load
    /// worker instead of cloning up to 500 entries (with their column lists)
    /// per navigation; mutation goes through `Arc::make_mut`, so a copy is
    /// paid only while a worker still holds the previous revision.
    pub folders: Arc<Vec<(String, FolderView)>>,
    /// session.txt's; see `rexplorer_core::settings::loaded_format`.
    pub format: u32,
    /// `key=value` lines this build does not read, written back as read.
    pub extra: Vec<(String, String)>,
    /// The lines of a folders.txt from a newer format that this build does not read, its `format=` line first.
    pub folders_extra: Vec<String>,
    /// The folders this window remembered or forgot since it last wrote folders.txt: only these go over what other
    /// windows wrote meanwhile (`merge_folders`).
    pub touched: Vec<String>,
    /// Reset Folders since the last write: what other windows wrote before it goes too.
    pub cleared: bool,
}

/// One folder's remembered view, sort, grouping and columns.
#[derive(Debug, Clone, PartialEq)]
pub struct FolderView {
    pub view: String,
    /// Shell column and descending.
    pub sort: (u32, bool),
    pub group: Option<u32>,
    /// The shown columns in display order: shell index and width in 96-DPI pixels (0 = the shell's default). Empty
    /// means the folder's default columns.
    pub cols: Vec<(u32, i32)>,
    /// Per-folder density override (compact|balanced|gallery|roomy); empty = shared preset.
    pub density: String,
}

/// folders.txt keys of the defaults "Apply to Folders" stores: no path starts with `*`, so an older build reads them
/// as two folders nobody opens.
pub const DEFAULT_GENERAL: &str = "*general";
pub const DEFAULT_PICTURES: &str = "*pictures";

const MAX_FOLDERS: usize = 500;
/// Version 2 reserves the density field. Version 1 may have either the old
/// six-field rows or the transitional seven-field rows; both migrate.
const FOLDERS_FORMAT: u32 = 2;
/// Every column the Choose Details dialog can check (core's `all_columns` asks up to 1000 indices). 1.0.0 kept 32 and
/// skips a line longer than 2048 bytes: it still opens the file and forgets only that folder's view.
const MAX_COLS: usize = 1000;
/// Room for MAX_COLS `index:width` pairs and a long path.
const MAX_LINE: usize = 16 * 1024;
const MAX_SESSION_TABS: usize = 256;
const MAX_SESSION_BYTES: usize = MAX_SESSION_TABS * 32_768 * 4;
const MAX_FOLDERS_BYTES: usize = (MAX_FOLDERS + 1) * (MAX_LINE + 2);

impl Session {
    /// Stores `fv` for the folder as the most recent, dropping the oldest past the cap.
    pub fn remember(&mut self, key: &str, fv: FolderView) {
        if self
            .folders
            .first()
            .is_some_and(|(k, current)| k.eq_ignore_ascii_case(key) && *current == fv)
        {
            return;
        }
        let folders = Arc::make_mut(&mut self.folders);
        folders.retain(|(k, _)| !k.eq_ignore_ascii_case(key));
        folders.insert(0, (key.to_string(), fv));
        self.touched.push(key.to_string());
        cap(folders);
    }

    /// Forgets the folders `drop` picks.
    #[cfg(test)]
    pub fn forget(&mut self, drop: impl Fn(&str) -> bool) {
        let (gone, kept) = std::mem::take(Arc::make_mut(&mut self.folders))
            .into_iter()
            .partition(|(k, _)| drop(k));
        self.folders = Arc::new(kept);
        self.touched.extend(gone.into_iter().map(|(k, _): (String, FolderView)| k));
    }

    /// Adopt only the committed preference store, never the candidate's
    /// tab/window restore context.
    pub fn adopt_folders(&mut self, candidate: Session) {
        self.folders = candidate.folders;
        self.folders_extra = candidate.folders_extra;
        self.touched = candidate.touched;
        self.cleared = candidate.cleared;
    }

    /// Reset Folders: every folder and both defaults, here and, at the next write, in folders.txt.
    pub fn reset_folders(&mut self) {
        (self.folders, self.touched, self.cleared) = (Arc::new(Vec::new()), Vec::new(), true);
    }
}

/// The oldest folder goes past the cap, never a default.
fn cap(f: &mut Vec<(String, FolderView)>) {
    while f.len() > MAX_FOLDERS {
        let Some(i) = f.iter().rposition(|(k, _)| !k.starts_with('*')) else {
            break;
        };
        f.remove(i);
    }
}

/// What folders.txt holds after this window writes: the `touched` folders as `mine` has them (gone where `mine` no
/// longer has them), most recent first, then what is on `disk` (written by every window) for the rest; nothing of
/// `disk` after a Reset Folders (`cleared`).
pub fn merge_folders(
    disk: Vec<(String, FolderView)>,
    mine: &[(String, FolderView)],
    touched: &[String],
    cleared: bool,
) -> Vec<(String, FolderView)> {
    let is_touched = |k: &str| touched.iter().any(|t| t.eq_ignore_ascii_case(k));
    let mut out: Vec<(String, FolderView)> =
        mine.iter().filter(|(k, _)| is_touched(k)).cloned().collect();
    if !cleared {
        out.extend(disk.into_iter().filter(|(k, _)| !is_touched(k)));
    }
    cap(&mut out);
    out
}

/// A `format=` line, then one folder per line, tab-separated, the name last (paths may hold anything but a tab or
/// newline): `view sort-col desc(0|1) group-col(or -) idx:width,idx:width,... density name`. An FTP password never goes in.
/// `extra` (from [`parse_folders`]) goes last, and its own `format=` line replaces this build's.
pub fn format_folders(f: &[(String, FolderView)], extra: &[String]) -> String {
    let mut out = if extra.is_empty() {
        format!("format={FOLDERS_FORMAT}\n")
    } else {
        String::new()
    };
    for (key, v) in f
        .iter()
        .filter(|(k, v)| writable(k) && !v.view.contains(['\t', '\r', '\n']))
        .take(MAX_FOLDERS)
    {
        let cols: Vec<String> =
            v.cols.iter().take(MAX_COLS).map(|(i, w)| format!("{i}:{w}")).collect();
        let group = v.group.map_or("-".to_string(), |g| g.to_string());
        out.push_str(&format!(
            "{}\t{}\t{}\t{}\t{}\t{}\t{}\n",
            v.view,
            v.sort.0,
            v.sort.1 as u8,
            group,
            cols.join(","),
            v.density,
            key
        ));
    }
    for line in extra {
        out.push_str(line);
        out.push('\n');
    }
    out
}

/// Whether `format_folders` writes a folder named `key`: not one with a tab or line break, nor an FTP name with a password.
fn writable(key: &str) -> bool {
    !key.is_empty() && !key.contains(['\t', '\r', '\n']) && crate::connect::redact(key) == key
}

/// Reads `format_folders` text: the folders, and the lines to keep. A line that is too long, short or has a bad number
/// is skipped, unless the file is from a newer format: then it is kept, with the `format=` line, for `format_folders`.
pub fn parse_folders(text: &str) -> (Vec<(String, FolderView)>, Vec<String>) {
    let mut out: Vec<(String, FolderView)> = Vec::new();
    let (mut version, mut unread) = (None, Vec::new());
    for line in text.lines().filter(|l| l.len() <= MAX_LINE) {
        if let Some(v) = line.strip_prefix("format=") {
            version = Some(v);
            continue;
        }
        if out.len() >= MAX_FOLDERS {
            break;
        }
        let f: Vec<&str> = line.splitn(7, '\t').collect();
        let (view, col, desc, group, cols, density, key) = match f[..] {
            [view, col, desc, group, cols, density, key] => {
                (view, col, desc, group, cols, density, key)
            }
            // Pre-density lines: no override column.
            [view, col, desc, group, cols, key] => (view, col, desc, group, cols, "", key),
            _ => {
                unread.push(line);
                continue;
            }
        };
        let (Ok(col), true) = (col.parse::<u32>(), matches!(desc, "0" | "1")) else {
            unread.push(line);
            continue;
        };
        let group = match group {
            "-" => Some(None),
            g => g.parse().ok().map(Some),
        };
        let cols: Option<Vec<(u32, i32)>> = cols
            .split(',')
            .filter(|c| !c.is_empty())
            .map(|c| {
                c.split_once(':').and_then(|(i, w)| {
                    Some((i.parse().ok()?, w.parse::<i32>().ok()?.clamp(0, 4000)))
                })
            })
            .collect();
        let (Some(group), Some(mut cols)) = (group, cols) else {
            unread.push(line);
            continue;
        };
        if key.is_empty() || out.iter().any(|(k, _)| k.eq_ignore_ascii_case(key)) {
            continue;
        }
        cols.truncate(MAX_COLS);
        out.push((
            key.to_string(),
            FolderView {
                view: view.to_string(),
                sort: (col, desc == "1"),
                group,
                cols,
                density: density.to_string(),
            },
        ));
    }
    let format = loaded_format(version).max(FOLDERS_FORMAT);
    let keep = std::iter::once(format!("format={format}"))
        .chain(unread.into_iter().take(MAX_FOLDERS).map(str::to_string));
    (
        out,
        if format > FOLDERS_FORMAT {
            keep.collect()
        } else {
            Vec::new()
        },
    )
}

pub fn folders_path() -> PathBuf {
    path().with_file_name("folders.txt")
}

impl Default for Session {
    fn default() -> Self {
        Session {
            tabs: Vec::new(),
            active: 0,
            view: "details".to_string(),
            show_tree: false,
            show_sidebar: true,
            show_preview: false,
            show_details: false,
            tree_width: 0,
            preview_width: 0,
            split: None,
            split_focus_second: false,
            split_ratio: 500,
            compare_content: false,
            folders: Arc::new(Vec::new()),
            format: FORMAT,
            extra: Vec::new(),
            folders_extra: Vec::new(),
            touched: Vec::new(),
            cleared: false,
        }
    }
}

pub fn parse(text: &str) -> Session {
    let mut s = Session::default();
    let (mut version, mut has_sidebar) = (None, false);
    for line in text.lines() {
        let Some((k, v)) = line.trim_end_matches('\r').split_once('=') else {
            continue;
        };
        match k {
            "format" => version = Some(v),
            "tab" => {
                // Longer than any Windows path: Windows takes 12 s to refuse a damaged 40,000-character one.
                if s.tabs.len() < MAX_SESSION_TABS
                    && !v.is_empty()
                    && v.encode_utf16().count() < 32_767
                {
                    s.tabs.push(v.to_string())
                }
            }
            "active" => s.active = v.trim().parse().unwrap_or(0),
            "view" => {
                if !v.is_empty() {
                    s.view = v.to_string()
                }
            }
            "tree" => s.show_tree = v.trim() != "0",
            "sidebar" => {
                s.show_sidebar = v.trim() != "0";
                has_sidebar = true;
            }
            "preview" => s.show_preview = v.trim() != "0",
            "details" => s.show_details = v.trim() != "0",
            "tree_width" => s.tree_width = v.trim().parse().unwrap_or(s.tree_width),
            "preview_width" => s.preview_width = v.trim().parse().unwrap_or(s.preview_width),
            "split" => s.split = v.trim().parse().ok(),
            "split_focus" => s.split_focus_second = v.trim() == "second",
            "split_ratio" => s.split_ratio = v.trim().parse().unwrap_or(s.split_ratio),
            "compare_rules" => s.compare_content = v.split(';').any(|r| r.trim() == "content=1"),
            _ => s.extra.push((k.to_string(), v.to_string())),
        }
    }
    // Format 0 (no `format=`): one from before the sidebar had the tree on by default; it gets the sidebar instead.
    if version.is_none() && !has_sidebar {
        s.show_tree = false;
    }
    s.format = loaded_format(version);
    s.show_details &= !s.show_preview;
    s.active = s.active.min(s.tabs.len().saturating_sub(1));
    // A split naming the active tab, or no saved tab, is one pane.
    s.split = s.split.filter(|&t| t < s.tabs.len() && t != s.active);
    s.split_ratio = s.split_ratio.clamp(100, 900);
    s.tree_width = if s.tree_width == 0 {
        0
    } else {
        s.tree_width.clamp(120, 1200)
    };
    s.preview_width = if s.preview_width == 0 {
        0
    } else {
        s.preview_width.clamp(120, 1200)
    };
    s
}

pub fn format(s: &Session) -> String {
    let mut out = format!("format={}\n", s.format);
    // A name from an FTP server can hold a line break: written as is it would add lines (another tab=, opened at
    // the next start) to this file.
    let kept: Vec<usize> =
        (0..s.tabs.len()).filter(|&i| !s.tabs[i].contains(['\r', '\n'])).collect();
    for &i in &kept {
        out.push_str(&format!("tab={}\n", crate::connect::redact(&s.tabs[i])));
    }
    // The active tab among those written; when it is the one skipped, the nearest one.
    let active = kept
        .iter()
        .enumerate()
        .min_by_key(|(_, i)| i.abs_diff(s.active))
        .map_or(0, |(n, _)| n);
    out.push_str(&format!(
        "active={}\nview={}\ntree={}\nsidebar={}\npreview={}\ndetails={}\ntree_width={}\npreview_width={}\n",
        active, s.view, s.show_tree as u8, s.show_sidebar as u8, s.show_preview as u8, s.show_details as u8, s.tree_width, s.preview_width
    ));
    // The other pane's tab among those written (none when it was skipped or is the active one).
    if let Some(split) =
        s.split.and_then(|t| kept.iter().position(|&i| i == t)).filter(|&n| n != active)
    {
        out.push_str(&format!(
            "split={split}\nsplit_focus={}\n",
            if s.split_focus_second {
                "second"
            } else {
                "first"
            }
        ));
    }
    if s.split.is_some() || s.split_ratio != 500 {
        out.push_str(&format!("split_ratio={}\n", s.split_ratio));
    }
    if s.compare_content {
        out.push_str("compare_rules=content=1\n");
    }
    for (k, v) in &s.extra {
        out.push_str(&format!("{k}={v}\n"));
    }
    out
}

/// Whether startup reopens the saved tabs: always after a crash; with restore_tabs only for a plain launch of the first window.
pub fn restores(
    recover: bool,
    restore_tabs: bool,
    new_window: bool,
    names_something: bool,
) -> bool {
    recover || (restore_tabs && !new_window && !names_something)
}

/// The saved tabs for a recovery start: one whose parsing name (`parsing`) is among the places that were loading
/// (`loading`, one per line) opens `home` instead.
pub fn recover_tabs(
    saved: Vec<String>,
    loading: &str,
    parsing: impl Fn(&str) -> String,
    home: &str,
) -> Vec<String> {
    saved
        .into_iter()
        .map(|n| {
            let p = parsing(&n);
            if loading.lines().any(|l| !l.is_empty() && l.eq_ignore_ascii_case(&p)) {
                home.to_string()
            } else {
                n
            }
        })
        .collect()
}

pub fn path() -> PathBuf {
    let base = std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    base.join("rexplorer").join("session.txt")
}

pub fn load() -> Session {
    let mut s = load_from(&path());
    let (folders, extra) =
        rexplorer_core::settings::read_limited(&folders_path(), MAX_FOLDERS_BYTES)
            .map(|t| parse_folders(&t))
            .unwrap_or_default();
    (s.folders, s.folders_extra) = (Arc::new(folders), extra);
    s
}

pub fn save(s: &mut Session) {
    let p = path();
    if let Some(dir) = p.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let _ = save_to(&p, s);
    let _ = save_folders(s);
}

/// A failure identifies the exact persistence stage instead of silently
/// collapsing a lock timeout, a bad file, and a failed atomic publish.
#[derive(Debug)]
enum FolderSaveError {
    MissingParent,
    Lock(rexplorer_core::settings::SettingsError),
    Read(rexplorer_core::settings::SettingsError),
    FutureFormat,
    RollbackBackup,
    Budget,
    Directory(std::io::Error),
    Publish(rexplorer_core::settings::SettingsError),
}

impl FolderSaveError {
    // No file names or paths in the operational log.
    fn diagnostic(&self) -> (&'static str, Option<std::io::ErrorKind>) {
        match self {
            Self::MissingParent => ("missing-parent", None),
            Self::Lock(e) => ("lock", Some(e.kind())),
            Self::Read(e) => ("read", Some(e.kind())),
            Self::FutureFormat => ("future-format", None),
            Self::RollbackBackup => ("rollback-backup", None),
            Self::Budget => ("budget", None),
            Self::Directory(e) => ("directory", Some(e.kind())),
            Self::Publish(e) => ("publish", Some(e.kind())),
        }
    }
}

/// Writes folders.txt as read again now (other windows write it too) with this window's changes over it, and takes
/// the result as this window's. Nothing changed, nothing written; a file that cannot be read is not written over.
pub fn save_folders(s: &mut Session) -> bool {
    match save_folders_to(&folders_path(), s) {
        Ok(()) => true,
        Err(error) => {
            let (stage, kind) = error.diagnostic();
            rexplorer_core::diag::event("folders-save", format!("stage={stage} kind={kind:?}"));
            false
        }
    }
}

fn save_folders_to(p: &Path, s: &mut Session) -> Result<(), FolderSaveError> {
    if s.touched.is_empty() && !s.cleared {
        return Ok(());
    }
    let dir = p.parent().ok_or(FolderSaveError::MissingParent)?;
    let _transaction = rexplorer_core::settings::transaction(dir).map_err(FolderSaveError::Lock)?;
    let (disk, extra) = match rexplorer_core::settings::read_limited(p, MAX_FOLDERS_BYTES) {
        Ok(t) => {
            let (disk, extra) = parse_folders(&t);
            // Do not downgrade a future file. Before the first v2 write keep
            // the exact v1 bytes for explicit rollback to older binaries.
            if !extra.is_empty() {
                return Err(FolderSaveError::FutureFormat);
            }
            if !t.lines().any(|l| {
                l.strip_prefix("format=").and_then(|v| v.parse::<u32>().ok())
                    == Some(FOLDERS_FORMAT)
            }) && !keep_folders_v1(p, t.as_bytes())
            {
                return Err(FolderSaveError::RollbackBackup);
            }
            (disk, extra)
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Default::default(),
        Err(e) => return Err(FolderSaveError::Read(e)),
    };
    let merged = merge_folders(disk, &s.folders, &s.touched, s.cleared);
    let text = format_folders(&merged, &extra);
    if text.len() > MAX_FOLDERS_BYTES || text.lines().any(|line| line.len() > MAX_LINE) {
        return Err(FolderSaveError::Budget);
    }
    std::fs::create_dir_all(dir).map_err(FolderSaveError::Directory)?;
    rexplorer_core::settings::write_atomic(p, text).map_err(FolderSaveError::Publish)?;
    // Publish succeeded: only now adopt the merged state and clear committed edits.
    // A folder the file cannot hold stays this window's for the session.
    s.touched.retain(|k| !writable(k));
    (s.folders, s.folders_extra, s.cleared) = (Arc::new(merged), extra, false);
    Ok(())
}

/// The previous user-data format is kept before any v2 write. An existing
/// backup is trusted only when it holds exactly the bytes about to be
/// replaced: after a rollback the old binary may have edited folders.txt
/// again, and an earlier backup may be empty or truncated. A mismatch is
/// never overwritten; the new copy rotates to `.bak.1`, `.bak.2`, ... (a
/// bounded run, then the migration is refused rather than writing without
/// a rollback copy). A candidate that is not a plain file (a link, a
/// directory) is likewise skipped, never followed.
fn keep_folders_v1(path: &Path, bytes: &[u8]) -> bool {
    use std::io::Write;
    let backup = path.with_extension("txt.v1.bak");
    for n in 0..=8 {
        let candidate = if n == 0 {
            backup.clone()
        } else {
            PathBuf::from(format!("{}.{n}", backup.display()))
        };
        match std::fs::OpenOptions::new().write(true).create_new(true).open(&candidate) {
            Ok(mut file) => {
                let ok = file.write_all(bytes).and_then(|_| file.sync_all()).is_ok();
                drop(file);
                if !ok {
                    let _ = std::fs::remove_file(&candidate);
                }
                return ok;
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                let same = std::fs::symlink_metadata(&candidate)
                    .is_ok_and(|m| m.is_file() && !m.is_symlink())
                    && rexplorer_core::settings::read_limited(&candidate, MAX_FOLDERS_BYTES)
                        .is_ok_and(|held| held.as_bytes() == bytes);
                if same {
                    return true;
                }
                // Not this file's rollback copy: keep it and rotate.
            }
            Err(_) => return false,
        }
    }
    false
}

fn read_session(p: &Path) -> std::result::Result<String, rexplorer_core::settings::SettingsError> {
    let text = rexplorer_core::settings::read_limited(p, MAX_SESSION_BYTES)?;
    if text
        .lines()
        .filter(|line| line.starts_with("tab="))
        .take(MAX_SESSION_TABS + 1)
        .count()
        > MAX_SESSION_TABS
    {
        return Err(rexplorer_core::settings::SettingsError::invalid_data(
            p,
            "session exceeds tab budget",
        ));
    }
    Ok(text)
}

pub fn load_from(p: &Path) -> Session {
    read_session(p).map(|t| parse(&t)).unwrap_or_default()
}

pub fn save_to(
    p: &Path,
    s: &Session,
) -> std::result::Result<(), rexplorer_core::settings::SettingsError> {
    use rexplorer_core::settings::{SettingsError, transaction};
    let dir = p.parent().unwrap_or_else(|| Path::new("."));
    let _transaction = transaction(dir)?;
    // An unreadable/oversized/newer session is never overwritten with a
    // default. A regular missing file allows a fresh session.
    match read_session(p) {
        Ok(text) if parse(&text).format > FORMAT => {
            return Err(SettingsError::invalid_data(
                p,
                "session format is newer than this build",
            ));
        }
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    let text = format(s);
    if s.tabs.len() > MAX_SESSION_TABS || text.len() > MAX_SESSION_BYTES || s.format > FORMAT {
        return Err(SettingsError::invalid_data(
            p,
            "session exceeds save budget or has newer format",
        ));
    }
    rexplorer_core::settings::write_atomic(p, text)
}

pub struct Debounce {
    min: Duration,
    last: Option<Instant>,
}

impl Debounce {
    pub fn new(min_interval: Duration) -> Debounce {
        Debounce {
            min: min_interval,
            last: None,
        }
    }

    pub fn should_save(&mut self, now: Instant) -> bool {
        if self.last.is_none_or(|l| now.saturating_duration_since(l) >= self.min) {
            self.last = Some(now);
            true
        } else {
            false
        }
    }

    /// How long until `should_save` says yes again.
    pub fn remaining(&self, now: Instant) -> Duration {
        self.last.map_or(Duration::ZERO, |l| {
            self.min.saturating_sub(now.saturating_duration_since(l))
        })
    }
}

#[cfg(test)]
#[path = "session_tests.rs"]
mod tests;

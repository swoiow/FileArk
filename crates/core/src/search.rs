//! Recursive name search through the shell namespace, delivered in batches.
use std::collections::{HashSet, VecDeque};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use windows::Win32::Foundation::PROPERTYKEY;
use windows::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_OFFLINE,
    FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS,
    FILE_ATTRIBUTE_RECALL_ON_OPEN,
    FILE_FLAG_OPEN_NO_RECALL,
};
use windows::Win32::System::SystemServices::{
    SFGAO_FOLDER,
    SFGAO_HIDDEN,
    SFGAO_LINK,
    SFGAO_STREAM,
};
use windows::core::{GUID, Result};

use crate::com::Pidl;
use crate::folder::ShellFolder;
use crate::item::ShellItem;
use crate::query::{Query, local_day};

/// One matching item and the editing name of the folder that contains it.
pub struct Hit {
    pub item: ShellItem,
    pub folder: String,
    /// The containing folder's absolute PIDL.
    pub pidl: Pidl,
}

/// What the walk goes into besides plain folders.
#[derive(Clone, Copy)]
pub struct Scope {
    /// Hidden `C:\$...` system folders.
    pub system: bool,
    /// Archives the shell opens as folders (ZIP, CAB...).
    pub archives: bool,
    /// Folders below the root: false searches the root folder alone ("Current folder only").
    pub recursive: bool,
    /// The two view settings, "Show hidden items" and "Show protected operating system files" (see `listed`).
    pub hidden: bool,
    pub protected: bool,
}

impl Default for Scope {
    fn default() -> Scope {
        Scope {
            system: true,
            archives: false,
            recursive: true,
            hidden: false,
            protected: false,
        }
    }
}

/// Whether a search lists `item` (and walks into it): hidden items always, as 1.0.0 did; protected operating system
/// files (hidden and system) only when the list would show them, with both settings on (`ShellItem::is_shown`).
pub fn listed(item: &ShellItem, scope: Scope) -> bool {
    item.is_shown(true, scope.hidden && scope.protected)
}

const PKEY_DATE_MODIFIED: PROPERTYKEY = PROPERTYKEY {
    fmtid: GUID::from_u128(0xB725F130_47EF_101A_A5F1_02608C9EEBAC),
    pid: 14,
};

/// Files over this are never read for a contents search.
const READ_LIMIT: u64 = 16 << 20;

/// The text of a regular file on the file system, lowercase, for a contents search. None when it is not one, is a
/// link or a cloud placeholder (reading it would download it), is over 16 MB or looks binary (`decode`).
/// shortcut: text files only (UTF-8, UTF-16 with a mark, the ANSI code page); Office and PDF files outside the index
/// need their IFilter, so they never match here. Upgrade by loading the IFilter of the extension.
pub fn read_text(path: &Path) -> Option<String> {
    read_text_with(path, &|| {})
}

/// `read_text`, with `between` run between its two openings (a test swaps the file there).
fn read_text_with(path: &Path, between: &dyn Fn()) -> Option<String> {
    use std::io::Read;
    use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
    use std::os::windows::io::AsRawHandle;

    use windows::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION,
        FILE_FLAG_OPEN_REPARSE_POINT,
        FILE_READ_ATTRIBUTES,
        GetFileInformationByHandle,
    };
    const SKIP: u32 = FILE_ATTRIBUTE_OFFLINE.0
        | FILE_ATTRIBUTE_RECALL_ON_OPEN.0
        | FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS.0;
    // `is_file` is false for a link: one can lead to another computer or to a pipe that never ends.
    let readable = |m: &std::fs::Metadata| {
        m.is_file() && m.file_attributes() & SKIP == 0 && m.len() <= READ_LIMIT
    };
    let id = |f: &std::fs::File| {
        let mut info = BY_HANDLE_FILE_INFORMATION::default();
        unsafe {
            GetFileInformationByHandle(
                windows::Win32::Foundation::HANDLE(f.as_raw_handle()),
                &mut info,
            )
        }
        .ok()?;
        Some((
            info.dwVolumeSerialNumber,
            info.nFileIndexHigh,
            info.nFileIndexLow,
        ))
    };
    // The name itself, a link at it not followed: refused when it is one.
    let named = std::fs::OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES.0)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0 | FILE_FLAG_OPEN_NO_RECALL.0)
        .open(path)
        .ok()?;
    named.metadata().ok().filter(readable)?;
    let want = id(&named)?;
    between();
    // Opened again to read (a cloud file's data comes through its filter): a link or another file put at the name
    // meanwhile has another file id and is not read. The file can still grow.
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(FILE_FLAG_OPEN_NO_RECALL.0)
        .open(path)
        .ok()?;
    file.metadata().ok().filter(readable)?;
    (id(&file)? == want).then_some(())?;
    let mut bytes = Vec::new();
    file.take(READ_LIMIT + 1).read_to_end(&mut bytes).ok()?;
    if bytes.len() as u64 > READ_LIMIT {
        return None;
    }
    Some(decode(&bytes)?.to_lowercase())
}

/// A whole text file's bytes as text: UTF-16 with its mark, UTF-8 (with a mark, or when the bytes are valid UTF-8),
/// else the system's ANSI code page (a Windows-1252 file on a Western system). None when it looks binary: a NUL in the
/// first 8 KB without a UTF-16 mark.
fn decode(bytes: &[u8]) -> Option<String> {
    let utf16 = |rest: &[u8], word: fn([u8; 2]) -> u16| {
        String::from_utf16_lossy(
            &rest.as_chunks::<2>().0.iter().map(|&c| word(c)).collect::<Vec<u16>>(),
        )
    };
    Some(match bytes {
        [0xFF, 0xFE, rest @ ..] => utf16(rest, u16::from_le_bytes),
        [0xFE, 0xFF, rest @ ..] => utf16(rest, u16::from_be_bytes),
        all if all[..all.len().min(8192)].contains(&0) => return None,
        [0xEF, 0xBB, 0xBF, rest @ ..] => String::from_utf8_lossy(rest).into_owned(),
        all => std::str::from_utf8(all)
            .map_or_else(|_| crate::dragdrop::ansi_to_string(all), str::to_owned),
    })
}

/// Whether `item` (with `attrs` holding at least SFGAO_FOLDER and SFGAO_STREAM) answers `query`: the names on its
/// display and file names, the rest read only when a term needs it.
fn hit(item: &ShellItem, attrs: u32, query: &Query) -> bool {
    // A zip is a folder to the shell but a file to the user.
    let folder = attrs & SFGAO_FOLDER.0 != 0 && attrs & SFGAO_STREAM.0 == 0;
    query.matches_lazy(
        &item.display_name(),
        || item.file_name(),
        || item.parsing_name(),
        || folder,
        || item.size(),
        || item.property_time(&PKEY_DATE_MODIFIED).and_then(local_day),
        || read_text(Path::new(&item.parsing_name())),
    )
}

/// Breadth-first search below `root` for `query`. Call it on a worker thread initialized with `ComInit::mta()`.
///
/// Hits stream in batches of at most 256. Cancellation is checked between
/// entries, including names-only searches. A root error is fatal; an inaccessible
/// child is skipped and the first provider error is returned after the remaining walk.
pub fn walk(
    root: &Pidl,
    query: &Query,
    scope: Scope,
    cancel: &AtomicBool,
    sink: &mut dyn FnMut(Vec<Hit>),
) -> Result<()> {
    let mut queue = VecDeque::from([root.clone()]);
    let mut first_error = None;
    let mut first = true;
    let mut seen: HashSet<String> = HashSet::new();
    while let Some(pidl) = queue.pop_front() {
        if cancel.load(Ordering::Relaxed) {
            return Ok(());
        }
        let folder = match ShellFolder::from_pidl(&pidl) {
            Ok(f) => f,
            Err(e) if first => return Err(e),
            Err(e) => {
                first_error.get_or_insert(e);
                continue;
            }
        };
        let root = first;
        first = false;
        let mut hits = Vec::new();
        let listed = folder.enumerate_stream(|item| {
            if cancel.load(Ordering::Relaxed) {
                return false;
            }
            let mask = SFGAO_FOLDER.0 | SFGAO_STREAM.0 | SFGAO_LINK.0 | SFGAO_HIDDEN.0;
            let attrs = item.attributes(mask);
            if !scope.system
                && attrs & SFGAO_HIDDEN.0 != 0
                && item.parsing_name().starts_with(r"C:\$")
            {
                return true;
            }
            if attrs & SFGAO_HIDDEN.0 != 0 && !listed(&item, scope) {
                return true;
            }
            let skip = SFGAO_LINK.0 | if scope.archives { 0 } else { SFGAO_STREAM.0 };
            // Junction loops reach the same folder again under a new path; the visited set ends them. Keyed by the
            // exact name: two folders that differ only in case are two folders in a case-sensitive directory.
            if scope.recursive
                && attrs & SFGAO_FOLDER.0 != 0
                && attrs & skip == 0
                && seen.insert(item.parsing_name())
            {
                queue.push_back(folder.child_pidl(&item));
            }
            if hit(&item, attrs, query) {
                hits.push(Hit {
                    item,
                    folder: folder.editing_name.clone(),
                    pidl: folder.pidl.clone(),
                });
            }
            if hits.len() >= 256 {
                sink(std::mem::take(&mut hits));
            }
            !cancel.load(Ordering::Relaxed)
        });
        if !hits.is_empty() && !cancel.load(Ordering::Relaxed) {
            sink(hits);
        }
        if let Err(e) = listed {
            if root {
                return Err(e);
            }
            first_error.get_or_insert(e);
        }
    }
    first_error.map_or(Ok(()), Err)
}

#[cfg(test)]
#[path = "search_tests.rs"]
mod tests;

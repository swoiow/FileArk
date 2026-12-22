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
/// `sink` gets each folder's hits as soon as that folder is done. `cancel` is checked before every
/// folder, and before every file whose contents are read; setting it makes the walk return `Ok(())`. Links are never entered, archives (`SFGAO_STREAM`) and hidden
/// `C:\$...` system folders only as `scope` says, and subfolders that fail to enumerate are skipped.
pub fn walk(
    root: &Pidl,
    query: &Query,
    scope: Scope,
    cancel: &AtomicBool,
    sink: &mut dyn FnMut(Vec<Hit>),
) -> Result<()> {
    let mut queue = VecDeque::from([root.clone()]);
    let reads = query.reads_contents();
    let mut first = true;
    let mut seen: HashSet<String> = HashSet::new();
    while let Some(pidl) = queue.pop_front() {
        if cancel.load(Ordering::Relaxed) {
            return Ok(());
        }
        let folder = match ShellFolder::from_pidl(&pidl) {
            Ok(f) => f,
            Err(e) if first => return Err(e),
            Err(_) => continue,
        };
        let items = match folder.enumerate() {
            Ok(i) => i,
            Err(e) if first => return Err(e),
            Err(_) => continue,
        };
        first = false;
        let mut hits = Vec::new();
        for item in items {
            if reads && cancel.load(Ordering::Relaxed) {
                break;
            }
            let mask = SFGAO_FOLDER.0 | SFGAO_STREAM.0 | SFGAO_LINK.0 | SFGAO_HIDDEN.0;
            let attrs = item.attributes(mask);
            if !scope.system
                && attrs & SFGAO_HIDDEN.0 != 0
                && item.parsing_name().starts_with(r"C:\$")
            {
                continue;
            }
            if attrs & SFGAO_HIDDEN.0 != 0 && !listed(&item, scope) {
                continue;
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
        }
        if !hits.is_empty() {
            sink(hits);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::ComInit;

    fn temp_root(tag: &str) -> std::path::PathBuf {
        std::env::temp_dir().join(format!("rexplorer-search-{tag}-{}", std::process::id()))
    }

    #[test]
    fn walk_finds_nested_file() {
        let _c = ComInit::mta();
        let dir = temp_root("nested");
        std::fs::create_dir_all(dir.join("a").join("b")).unwrap();
        for p in ["a/b/needle-x.txt", "needle-y.txt", "other.txt"] {
            std::fs::write(dir.join(p), b"x").unwrap();
        }
        let root = ShellFolder::parse(dir.to_str().unwrap()).map(|f| f.pidl);
        let want = ShellFolder::parse(dir.join("a").join("b").to_str().unwrap()).unwrap().pidl;
        let mut hits = Vec::new();
        let res = root.and_then(|r| {
            walk(
                &r,
                &Query::parse("needle"),
                Scope::default(),
                &AtomicBool::new(false),
                &mut |h| hits.extend(h),
            )
        });
        std::fs::remove_dir_all(&dir).unwrap();
        res.unwrap();
        // Display names follow the user's "hide extensions for known file types" setting.
        let bare = |s: String| s.trim_end_matches(".txt").to_string();
        let mut names: Vec<String> = hits.iter().map(|h| bare(h.item.display_name())).collect();
        names.sort();
        assert_eq!(names, ["needle-x", "needle-y"]);
        let x = hits.iter().find(|h| bare(h.item.display_name()) == "needle-x").unwrap();
        assert!(x.folder.ends_with('b'), "{}", x.folder);
        assert!(
            unsafe { windows::Win32::UI::Shell::ILIsEqual(want.as_ptr(), x.pidl.as_ptr()) }
                .as_bool(),
            "the hit carries its folder's PIDL"
        );
    }

    #[test]
    fn a_walk_that_is_not_recursive_stays_in_the_root_folder() {
        let _c = ComInit::mta();
        let dir = temp_root("shallow");
        std::fs::create_dir_all(dir.join("a")).unwrap();
        for p in ["a/needle-deep.txt", "needle-top.txt"] {
            std::fs::write(dir.join(p), b"x").unwrap();
        }
        let root = ShellFolder::parse(dir.to_str().unwrap()).unwrap().pidl;
        let names = |recursive| {
            let mut out = Vec::new();
            let scope = Scope {
                recursive,
                ..Scope::default()
            };
            walk(
                &root,
                &Query::parse("needle"),
                scope,
                &AtomicBool::new(false),
                &mut |h| out.extend(h.iter().map(|h| h.item.file_name())),
            )
            .unwrap();
            out.sort();
            out
        };
        let got = (names(true), names(false));
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(got.0, ["needle-deep.txt", "needle-top.txt"]);
        assert_eq!(got.1, ["needle-top.txt"]);
    }

    #[test]
    fn a_file_swapped_between_the_two_openings_is_not_read() {
        let dir = temp_root("swap");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.txt"), "magic").unwrap();
        std::fs::write(dir.join("b.txt"), "other").unwrap();
        let plain = read_text_with(&dir.join("a.txt"), &|| {});
        let swapped = read_text_with(&dir.join("a.txt"), &|| {
            std::fs::rename(dir.join("b.txt"), dir.join("a.txt")).unwrap()
        });
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(plain.as_deref(), Some("magic"));
        assert_eq!(
            swapped, None,
            "another file at the name is not what was checked"
        );
    }

    #[test]
    fn a_walk_lists_protected_files_only_when_both_settings_show_them() {
        use windows::Win32::Storage::FileSystem::{
            FILE_ATTRIBUTE_HIDDEN,
            FILE_ATTRIBUTE_SYSTEM,
            SetFileAttributesW,
        };
        let _c = ComInit::mta();
        let dir = temp_root("protected");
        std::fs::create_dir_all(&dir).unwrap();
        for n in ["needle.txt", "needle-h.txt", "needle-p.txt"] {
            std::fs::write(dir.join(n), b"x").unwrap();
        }
        let set = |n: &str, a| {
            unsafe { SetFileAttributesW(&windows::core::HSTRING::from(dir.join(n).as_os_str()), a) }
                .unwrap()
        };
        set("needle-h.txt", FILE_ATTRIBUTE_HIDDEN);
        set(
            "needle-p.txt",
            FILE_ATTRIBUTE_HIDDEN | FILE_ATTRIBUTE_SYSTEM,
        );
        let root = ShellFolder::parse(dir.to_str().unwrap()).unwrap().pidl;
        let names = |hidden, protected| {
            let mut out = Vec::new();
            walk(
                &root,
                &Query::parse("needle"),
                Scope {
                    hidden,
                    protected,
                    ..Scope::default()
                },
                &AtomicBool::new(false),
                &mut |h| out.extend(h.iter().map(|h| h.item.file_name())),
            )
            .unwrap();
            out.sort();
            out
        };
        let got = [names(false, false), names(true, false), names(false, true), names(true, true)];
        std::fs::remove_dir_all(&dir).unwrap();
        // Hidden items are listed whatever the settings, as in 1.0.0.
        for g in &got[..3] {
            assert_eq!(g, &["needle-h.txt", "needle.txt"]);
        }
        assert_eq!(got[3], ["needle-h.txt", "needle-p.txt", "needle.txt"]);
    }

    #[test]
    fn a_walk_enters_both_of_two_folders_that_differ_only_in_case() {
        let _c = ComInit::mta();
        let dir = temp_root("case");
        std::fs::create_dir_all(&dir).unwrap();
        let on = std::process::Command::new("fsutil.exe")
            .args(["file", "setCaseSensitiveInfo"])
            .arg(&dir)
            .arg("enable")
            .output()
            .is_ok_and(|o| o.status.success());
        if !on {
            let _ = std::fs::remove_dir_all(&dir);
            eprintln!("skipped: this volume has no case-sensitive folders");
            return;
        }
        // env: fsutil can report success on volumes that still fold case (redirected
        // TEMP, non-NTFS); verify the twins are really two folders before asserting.
        let made = ["Sub", "sub"].iter().all(|d| {
            std::fs::create_dir_all(dir.join(d)).is_ok()
                && std::fs::write(dir.join(d).join("needle.txt"), b"x").is_ok()
        }) && std::fs::read_dir(&dir).is_ok_and(|mut e| e.by_ref().count() == 2);
        if !made {
            let _ = std::fs::remove_dir_all(&dir);
            eprintln!("skipped: this volume folds folder case despite fsutil");
            return;
        }
        let root = ShellFolder::parse(dir.to_str().unwrap()).unwrap().pidl;
        let mut folders = Vec::new();
        walk(
            &root,
            &Query::parse("needle"),
            Scope::default(),
            &AtomicBool::new(false),
            &mut |h| folders.extend(h.into_iter().map(|h| h.folder)),
        )
        .unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        folders.sort();
        // By name: %TEMP% may be spelled with 8.3 names (hosted runners).
        let names: Vec<&str> = folders.iter().filter_map(|f| f.rsplit('\\').next()).collect();
        assert_eq!(names, ["Sub", "sub"]);
    }

    #[test]
    fn walk_stops_when_cancelled() {
        let _c = ComInit::mta();
        let dir = temp_root("cancel");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("needle.txt"), b"x").unwrap();
        let root = ShellFolder::parse(dir.to_str().unwrap()).unwrap().pidl;
        let mut calls = 0;
        let res = walk(
            &root,
            &Query::parse("needle"),
            Scope::default(),
            &AtomicBool::new(true),
            &mut |_| calls += 1,
        );
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(res.is_ok());
        assert_eq!(calls, 0);
    }

    #[test]
    fn walk_applies_filters() {
        let _c = ComInit::mta();
        let dir = temp_root("filters");
        std::fs::create_dir_all(dir.join("photos")).unwrap();
        std::fs::write(dir.join("photos").join("trip.jpg"), vec![0u8; 3000]).unwrap();
        std::fs::write(dir.join("trip.txt"), b"x").unwrap();
        std::fs::write(dir.join("Tamaño.txt"), b"").unwrap();
        let root = ShellFolder::parse(dir.to_str().unwrap()).unwrap().pidl;
        let names = |q: &str| {
            let mut out = Vec::new();
            walk(
                &root,
                &Query::parse(q),
                Scope::default(),
                &AtomicBool::new(false),
                &mut |h| out.extend(h.iter().map(|h| h.item.file_name())),
            )
            .unwrap();
            out.sort();
            out
        };
        let got = [
            names("trip"),
            names("kind:picture"),
            names("kind:folder"),
            names("trip size:>2kb"),
            names("maÑ size:empty"),
            names("ext:txt date:today"),
        ];
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(got[0], ["trip.jpg", "trip.txt"]);
        assert_eq!(got[1], ["trip.jpg"]);
        assert_eq!(got[2], ["photos"]);
        assert_eq!(got[3], ["trip.jpg"]);
        assert_eq!(got[4], ["Tamaño.txt"]);
        assert_eq!(got[5], ["Tamaño.txt", "trip.txt"]);
    }

    #[test]
    fn decode_reads_ansi_text_that_is_not_utf8() {
        use windows::Win32::Globalization::GetACP;
        let cp1252 = b"Caf\xE9 cr\xE8me na\xEFve";
        // The system code page decides; on a Western system it is Windows-1252.
        if unsafe { GetACP() } == 1252 {
            assert_eq!(decode(cp1252).unwrap(), "Café crème naïve");
        }
        assert_eq!(
            decode("Café".as_bytes()).unwrap(),
            "Café",
            "valid UTF-8 stays UTF-8"
        );
        assert_eq!(decode(b"\xEF\xBB\xBFCaf\xC3\xA9").unwrap(), "Café");
        assert_eq!(decode(b"\xFF\xFEC\0a\0f\0\xE9\0").unwrap(), "Café");
        assert_eq!(decode(b"Caf\xE9\0"), None, "binary");
        assert_eq!(decode(b"").unwrap(), "");
    }

    #[test]
    fn content_search_reads_text_files_only() {
        let _c = ComInit::mta();
        let dir = temp_root("contents");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("utf8.txt"), "The Magic WORD here").unwrap();
        let utf16: Vec<u8> = [0xFEFFu16]
            .into_iter()
            .chain("the magic word again".encode_utf16())
            .flat_map(u16::to_le_bytes)
            .collect();
        std::fs::write(dir.join("utf16.txt"), utf16).unwrap();
        std::fs::write(dir.join("binary.bin"), b"magic word\0\0\x01").unwrap();
        let mut big = b"magic word ".to_vec();
        big.resize(READ_LIMIT as usize + 1, b'x');
        std::fs::write(dir.join("big.txt"), big).unwrap();
        std::fs::write(dir.join("other.txt"), "nothing").unwrap();
        std::fs::write(dir.join("cp1252.txt"), b"un caf\xE9 fuerte").unwrap();
        let root = ShellFolder::parse(dir.to_str().unwrap()).unwrap().pidl;
        let names = |q: &Query| {
            let mut out = Vec::new();
            walk(
                &root,
                q,
                Scope::default(),
                &AtomicBool::new(false),
                &mut |h| out.extend(h.iter().map(|h| h.item.file_name())),
            )
            .unwrap();
            out.sort();
            out
        };
        let got = [
            names(&Query::parse("content:magic")),
            names(&Query::parse("content:\"magic word\" -name:utf16*")),
            names(&Query::parse("magic")),
            names(&Query::parse("magic").with_deep(true)),
            names(&Query::parse("content:café")),
        ];
        let over = read_text(&dir.join("big.txt"));
        // Making a link needs a privilege or developer mode: without it there is nothing to check.
        let linked = std::os::windows::fs::symlink_file(dir.join("utf8.txt"), dir.join("link.txt"))
            .is_ok()
            && read_text(&dir.join("link.txt")).is_some();
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(got[0], ["utf16.txt", "utf8.txt"]);
        assert_eq!(got[1], ["utf8.txt"]);
        assert!(
            got[2].is_empty(),
            "plain words are names unless the option is on"
        );
        assert_eq!(got[3], got[0]);
        assert!(over.is_none(), "over the limit");
        assert!(!linked, "a link is not followed");
        if unsafe { windows::Win32::Globalization::GetACP() } == 1252 {
            assert_eq!(got[4], ["cp1252.txt"], "Windows-1252 text");
        }
    }
}

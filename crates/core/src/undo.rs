//! Undo and redo of the file operations made in rexplorer: each entry records what was done, and undoing it runs the inverse through IFileOperation, so the shell's progress, conflict and confirmation UI apply.
//! An undo only touches an item it can prove it made or moved: one with the file id it recorded, or for a paste or
//! drop, a name that was not there before holding what the source held. Such an item goes to the Recycle Bin as a copy
//! only while the source is still there as planned; the source itself (same id) is only ever moved back.
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use windows::Win32::Foundation::{
    E_ABORT,
    ERROR_CANCELLED,
    ERROR_FILENAME_EXCED_RANGE,
    ERROR_INVALID_NAME,
    HANDLE,
    HWND,
};
use windows::Win32::Storage::FileSystem::{
    FILE_FLAG_BACKUP_SEMANTICS,
    FILE_FLAG_OPEN_REPARSE_POINT,
    FILE_ID_INFO,
    FileIdInfo,
    GetFileInformationByHandleEx,
    GetVolumeInformationByHandleW,
};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
use windows::Win32::UI::Shell::{
    COPYENGINE_E_USER_CANCELLED,
    FILEOPERATION_FLAGS,
    FOF_ALLOWUNDO,
    FOF_NO_UI,
    FOF_NOCONFIRMATION,
    FOF_RENAMEONCOLLISION,
    FOF_WANTNUKEWARNING,
    FOFX_RECYCLEONDELETE,
    FOFX_SHOWELEVATIONPROMPT,
    FileOperation,
    IFileOperation,
    IFileOperationProgressSink,
    IFileOperationProgressSink_Impl,
    IShellFolder,
    IShellItem,
    SHCreateItemFromParsingName,
    SHCreateItemWithParent,
    SHELLSTATEA,
    SHGetSetSettings,
    SIGDN_DESKTOPABSOLUTEPARSING,
    SSF_NOCONFIRMRECYCLE,
};
use windows::core::{Error, HRESULT, HSTRING, PCWSTR, Ref, Result, implement};

use crate::com::{Pidl, lock, take_cotaskmem_string};
use crate::folder::ShellFolder;
use crate::item::ShellItem;
use crate::menu::ContextMenu;

/// A file system item's identity, (volume serial, 128-bit file id). It survives renames and edits, never a delete and
/// re-create (a creation time would: NTFS tunnels it to a file re-made under the same name).
pub type Id = (u64, [u8; 16]);

/// One thing that was done. Paths are full file system paths, as `ShellItem::parsing_name` gives them.
#[derive(Clone, Debug, PartialEq)]
pub enum Op {
    /// `from` was renamed to `to` (same folder); `id` is the item at `to`.
    Rename { from: String, to: String, id: Id },
    /// These items were made (New, shortcuts, copies of a paste or drop); undo sends to the Recycle Bin each one
    /// still there.
    Created(Vec<(String, Id)>),
    /// (original path, the Recycle Bin item's parsing name); undo restores them.
    Recycled(Vec<(String, String)>),
    /// (from, to, the item at `to`); undo moves each back.
    Moved(Vec<(String, String, Id)>),
    /// A paste or drop, read before it ran: it may be cancelled, skipped or still running. Undo works out from the
    /// destination then what it made and, from its id and the source path, whether it copied or moved.
    Transfer(Vec<Sent>),
    /// Tags and notes as they were before a change (no file is touched): the window puts them back itself, as only it
    /// holds the store (crates\app\src\tags.rs); `reverse` leaves this alone.
    Tags(crate::tags::Saved),
    /// Home rows (parsing names) taken off Home with Delete (`hid`), or shown again. Nothing on disk changes: the
    /// reversal only flips `hid`, and the app applies the op the reversal returns to its hidden list.
    Home { keys: Vec<String>, hid: bool },
}

/// One item of a paste or drop, read before the shell ran it.
#[derive(Clone, Debug, PartialEq)]
pub struct Sent {
    pub from: String,
    /// The destination folder.
    pub dest: String,
    /// The names (lowercase) in `dest` then that the shell could give this item (`could_be`): never claimed by an undo.
    taken: Vec<String>,
    /// The source then, which what it became must still show.
    was: Was,
}

/// A source of a paste or drop as it was planned.
#[derive(Clone, Debug, PartialEq)]
enum Was {
    /// Its size and last write (a copy or a move keeps both), and its id (a move within the volume keeps it).
    File(u64, SystemTime, Option<Id>),
    /// Its id (a move within the volume keeps it), the lowercase names directly inside it, sorted, and when it was
    /// planned (a copy, or a move to another volume, makes a new folder that holds the same names).
    Folder {
        id: Option<Id>,
        kids: Vec<String>,
        at: SystemTime,
    },
}

/// FILE_SUPPORTS_OPEN_BY_FILE_ID: the volume's file ids are stable (not FAT's or exFAT's directory slots).
const STABLE_IDS: u32 = 0x0100_0000;

/// The item at `p` now, the link itself for a link; None when it cannot be opened, or on a file system whose ids are
/// not stable (FAT and exFAT reuse a deleted file's slot) or that reports none.
pub fn id_of(p: &str) -> Option<Id> {
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::AsRawHandle;
    // No access right is needed to read the id; backup semantics opens folders too.
    let f = std::fs::OpenOptions::new()
        .access_mode(0)
        .custom_flags((FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT).0)
        .open(p)
        .ok()?;
    let h = HANDLE(f.as_raw_handle());
    let mut flags = 0u32;
    unsafe { GetVolumeInformationByHandleW(h, None, None, None, Some(&mut flags), None) }.ok()?;
    if flags & STABLE_IDS == 0 {
        return None;
    }
    // The 128-bit id: ReFS ids need more than the 64-bit file index.
    let mut i = FILE_ID_INFO::default();
    unsafe {
        GetFileInformationByHandleEx(
            h,
            FileIdInfo,
            (&mut i as *mut FILE_ID_INFO).cast(),
            size_of::<FILE_ID_INFO>() as u32,
        )
    }
    .ok()?;
    (i.FileId.Identifier != [0; 16]).then_some((i.VolumeSerialNumber, i.FileId.Identifier))
}

/// The undo and redo stacks. Every successful `take` is followed by exactly one `put`; `busy` stops a second Ctrl+Z
/// while the shell's progress dialog pumps messages.
#[derive(Default)]
pub struct Log {
    undo: Vec<Vec<Op>>,
    redo: Vec<Vec<Op>>,
    busy: bool,
}

const MAX_ENTRIES: usize = 32;
const RECYCLE_BIN: &str = "::{645FF040-5081-101B-9F08-00AA002F954E}";

fn abs(p: &str) -> bool {
    Path::new(p).is_absolute()
}

impl Op {
    /// The items at `paths` now, just made; one that cannot be identified is left out (no undo could prove it ours).
    pub fn created(paths: Vec<String>) -> Op {
        Op::Created(paths.into_iter().filter_map(|p| id_of(&p).map(|id| (p, id))).collect())
    }

    /// A rename just done; None when the renamed item cannot be identified.
    pub fn rename(from: String, to: String) -> Option<Op> {
        let id = id_of(&to)?;
        Some(Op::Rename { from, to, id })
    }

    /// (from, to) of moves just done, with the item now at `to`.
    fn moved(pairs: Vec<(String, String)>) -> Op {
        Op::Moved(pairs.into_iter().filter_map(|(f, t)| id_of(&t).map(|id| (f, t, id))).collect())
    }

    /// False for an Op that lists nothing, names a virtual (non file system) path, or renames onto itself.
    fn recordable(&self) -> bool {
        match self {
            Op::Rename { from, to, .. } => from != to && abs(from) && abs(to),
            Op::Created(v) => !v.is_empty() && v.iter().all(|(p, _)| abs(p)),
            Op::Recycled(v) => !v.is_empty() && v.iter().all(|(p, _)| abs(p)),
            Op::Moved(v) => !v.is_empty() && v.iter().all(|(a, b, _)| abs(a) && abs(b)),
            Op::Transfer(v) => !v.is_empty() && v.iter().all(|s| abs(&s.from) && abs(&s.dest)),
            Op::Tags(s) => !s.0.is_empty(),
            Op::Home { keys, .. } => !keys.is_empty(),
        }
    }
}

impl Log {
    pub fn record(&mut self, op: Op) {
        self.record_all(vec![op]);
    }

    /// One entry of several ops (a rename of many items): one Ctrl+Z reverses them all.
    pub fn record_all(&mut self, ops: Vec<Op>) {
        let ops: Vec<Op> = ops.into_iter().filter(Op::recordable).collect();
        // While a reversal runs its shell UI pumps messages: an entry recorded then would land out of order.
        if self.busy || ops.is_empty() {
            return;
        }
        self.undo.push(ops);
        if self.undo.len() > MAX_ENTRIES {
            self.undo.remove(0);
        }
        self.redo.clear();
    }

    /// Whether a reversal is running (its shell UI pumps messages).
    pub fn busy(&self) -> bool {
        self.busy
    }

    /// Whether Ctrl+Z has something to reverse.
    pub fn can_undo(&self) -> bool {
        !self.busy && !self.undo.is_empty()
    }

    /// The newest entry of undo (or redo); None while another one runs.
    pub fn take(&mut self, redo: bool) -> Option<Vec<Op>> {
        if self.busy {
            return None;
        }
        let e = if redo {
            self.redo.pop()
        } else {
            self.undo.pop()
        };
        self.busy = e.is_some();
        e
    }

    /// What the reversal did goes to the opposite stack; redo is not cleared here.
    pub fn put(&mut self, redo: bool, done: Vec<Op>) {
        self.finish(
            redo,
            Reversed {
                done,
                left: Vec::new(),
            },
        );
    }

    /// `put`, and what the reversal did not reach goes back on top of the stack it came from, so the next Ctrl+Z
    /// (or Ctrl+Y) acts on it.
    pub fn finish(&mut self, redo: bool, r: Reversed) {
        self.busy = false;
        let (same, other) = if redo {
            (&mut self.redo, &mut self.undo)
        } else {
            (&mut self.undo, &mut self.redo)
        };
        if !r.done.is_empty() {
            other.push(r.done);
        }
        if !r.left.is_empty() {
            same.push(r.left);
        }
    }
}

fn names_in(dir: &str) -> Option<Vec<String>> {
    Some(
        std::fs::read_dir(dir)
            .ok()?
            .filter_map(|e| e.ok())
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect(),
    )
}

/// A paste or drop of `sources` into `dest`, read before the shell runs it: each source as it is now, and the names
/// in `dest` its copy could get that are already taken. Sources that are gone, and a `dest` that cannot be read, give none.
pub fn plan_transfer(sources: &[String], dest: &str) -> Vec<Sent> {
    if sources.is_empty() {
        return Vec::new();
    }
    let Some(names) = names_in(dest) else {
        return Vec::new();
    };
    // Lowercase: a Replace may give the existing item the source's case, and it must still count as taken.
    let lower: Vec<String> = names.iter().map(|n| n.to_lowercase()).collect();
    let at = SystemTime::now();
    sources
        .iter()
        .filter_map(|s| {
            let name = file_name(s).to_lowercase();
            let m = std::fs::metadata(s).ok().filter(|_| !name.is_empty())?;
            let was = if m.is_dir() {
                Was::Folder {
                    id: id_of(s),
                    kids: kids(s)?,
                    at,
                }
            } else {
                Was::File(m.len(), m.modified().ok()?, id_of(s))
            };
            let taken = lower.iter().filter(|l| could_be(l, &name, m.is_dir())).cloned().collect();
            Some(Sent {
                from: s.clone(),
                dest: dest.to_string(),
                taken,
                was,
            })
        })
        .collect()
}

/// The lowercase names directly inside folder `p`, sorted.
fn kids(p: &str) -> Option<Vec<String>> {
    let mut v: Vec<String> = names_in(p)?.iter().map(|n| n.to_lowercase()).collect();
    v.sort();
    Some(v)
}

/// Whether the shell could have given a copy of `name` the name `n`, both lowercase: the name itself or, for "Keep
/// both" and a copy into its own folder, the stem followed by " (" or " - " ("x (2).txt", "x - copy.txt",
/// "x - copia.txt"). A folder's name has no extension.
fn could_be(n: &str, name: &str, folder: bool) -> bool {
    let split = |s: &str| s.rfind('.').filter(|&i| i > 0 && !folder).unwrap_or(s.len());
    let ((ns, ne), (stem, ext)) = (n.split_at(split(n)), name.split_at(split(name)));
    ne == ext
        && ns
            .strip_prefix(stem)
            .is_some_and(|r| r.is_empty() || r.starts_with(" (") || r.starts_with(" - "))
}

/// Whether `p` holds what the source held: for a file the same size and last write (2 s apart at most, FAT's step);
/// for a folder the source itself (moved within its volume), or a folder made since the plan holding the same names
/// (the shell's copy engine gives a copied folder a new creation time). A copy of an empty folder is never proven
/// (any empty folder made since would pass), so its undo leaves it: the safe side.
/// shortcut: a folder's names are compared one level deep, upgrade to a deeper compare if a wrong folder is ever claimed.
fn holds(p: &str, was: &Was) -> bool {
    let Ok(m) = std::fs::metadata(p) else {
        return false;
    };
    let near = |u: SystemTime, t: SystemTime| {
        u.max(t).duration_since(u.min(t)).is_ok_and(|d| d.as_secs() <= 2)
    };
    match was {
        Was::File(len, t, _) => {
            !m.is_dir() && m.len() == *len && m.modified().is_ok_and(|u| near(u, *t))
        }
        Was::Folder { kids: k, at, .. } => {
            m.is_dir()
                && (is_source(p, was)
                    || (!k.is_empty()
                        && m.created().is_ok_and(|c| c >= *at || near(c, *at))
                        && kids(p).as_ref() == Some(k)))
        }
    }
}

/// The item at `p` is the planned source itself (moved within its volume: the id is kept).
fn is_source(p: &str, was: &Was) -> bool {
    let (Was::File(_, _, id) | Was::Folder { id, .. }) = was;
    id.is_some() && id_of(p) == *id
}

/// The source path still holds what the plan read there: the same size and last write for a file, the same names
/// for a folder. A move that left part of a folder behind (a locked file) does not.
fn intact(p: &str, was: &Was) -> bool {
    match was {
        Was::File(..) => holds(p, was),
        Was::Folder { kids: k, .. } => Path::new(p).is_dir() && kids(p).as_ref() == Some(k),
    }
}

/// Where `s` landed, read after the shell ran it from `names` (its destination's names now, and lowercase): a name
/// that was not taken before, that the shell could have given it, holds what the source held and no other source of
/// the transfer `claimed`. Its own name first; else only a single such name proves which is ours. None for a
/// skipped, cancelled or replaced item.
fn landed(s: &Sent, names: &[(String, String)], claimed: &[String]) -> Option<String> {
    let name = file_name(&s.from).to_lowercase();
    let fresh: Vec<(String, &str)> = names
        .iter()
        .filter(|(_, l)| {
            could_be(l, &name, matches!(s.was, Was::Folder { .. })) && !s.taken.contains(l)
        })
        .map(|(n, l)| {
            (
                Path::new(&s.dest).join(n).to_string_lossy().into_owned(),
                l.as_str(),
            )
        })
        .filter(|(p, _)| !claimed.contains(p) && holds(p, &s.was))
        .collect();
    let own = fresh.iter().find(|(_, l)| *l == name);
    own.or(fresh.first().filter(|_| fresh.len() == 1)).map(|(p, _)| p.clone())
}

/// The names in `dir` now, each with its lowercase form.
fn names_lower(dir: &str) -> Vec<(String, String)> {
    names_in(dir)
        .unwrap_or_default()
        .into_iter()
        .map(|n| {
            let l = n.to_lowercase();
            (n, l)
        })
        .collect()
}

/// Flags for an operation the user can see: undoable, and allowed to ask for elevation.
/// Without FOFX_SHOWELEVATIONPROMPT the shell never shows the UAC prompt for a protected
/// destination; the operation just fails with access denied where Explorer would ask.
fn shown_flags() -> FILEOPERATION_FLAGS {
    FOF_ALLOWUNDO | FOFX_SHOWELEVATIONPROMPT
}

/// Explorer skips "Move to Recycle Bin?" when the user turned it off; a permanent delete still warns.
fn recycle_flags(confirm: bool) -> FILEOPERATION_FLAGS {
    let f = shown_flags() | FOFX_RECYCLEONDELETE | FOF_WANTNUKEWARNING;
    if confirm { f } else { f | FOF_NOCONFIRMATION }
}

fn too_long_to_recycle(path: &str) -> bool {
    path.encode_utf16().count() >= 260
}

/// Whether the Recycle Bin can take `path`: on a fixed drive (a share and a removable drive have none; the volume is
/// the one the file is really on, since a folder can be another volume's mount point), not too long for it, and that
/// volume's bin neither turned off nor smaller than the file. The shell deletes a file it cannot take for good (it
/// asks first). Anything that cannot be found out answers no: the caller then replaces in place, which loses no file.
pub fn bin_takes(path: &str) -> bool {
    type Settings = Option<(Option<u32>, Option<u32>)>;
    thread_local! {
        static LAST: RefCell<Option<(String, std::time::Instant, Settings)>> = const { RefCell::new(None) };
    }
    #[cfg(test)]
    if tests::no_bin() {
        return false;
    }
    if path.starts_with("\\\\") || too_long_to_recycle(path) {
        return false;
    }
    // The files of one folder are on one volume, and a sync's steps come folder by folder: the volume is asked once
    // for a run of them, and again after two seconds (the setting may have changed).
    let folder = Path::new(path)
        .parent()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_default();
    let bin = LAST.with_borrow_mut(|last| {
        if !last
            .as_ref()
            .is_some_and(|(f, at, _)| *f == folder && at.elapsed().as_secs() < 2)
        {
            *last = Some((folder, std::time::Instant::now(), volume_bin(path)));
        }
        last.as_ref().and_then(|l| l.2)
    });
    bin.is_some_and(|(nuke, max_mb)| {
        bin_holds(nuke, max_mb, std::fs::metadata(path).map_or(0, |m| m.len()))
    })
}

/// The Recycle Bin's settings (`NukeOnDelete`, `MaxCapacity` in MB) for the volume `path` is really on; None when
/// that is not a fixed drive, or cannot be found out.
fn volume_bin(path: &str) -> Option<(Option<u32>, Option<u32>)> {
    use windows::Win32::Storage::FileSystem::{
        GetDriveTypeW,
        GetVolumeNameForVolumeMountPointW,
        GetVolumePathNameW,
    };
    const DRIVE_FIXED: u32 = 3;
    let (mut root, mut volume) = ([0u16; 261], [0u16; 64]);
    // SAFETY: both calls write a terminated string into the buffer they are given.
    let known = unsafe {
        GetVolumePathNameW(&HSTRING::from(path), &mut root).is_ok()
            && GetDriveTypeW(PCWSTR(root.as_ptr())) == DRIVE_FIXED
            && GetVolumeNameForVolumeMountPointW(PCWSTR(root.as_ptr()), &mut volume).is_ok()
    };
    // `\\?\Volume{guid}\`: the settings are kept under the `{guid}`.
    let volume = String::from_utf16_lossy(&volume);
    let guid = volume
        .find('{')
        .and_then(|a| volume.find('}').map(|b| &volume[a..=b]))
        .filter(|_| known)?;
    let key = format!(
        "Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\BitBucket\\Volume\\{guid}"
    );
    Some((
        crate::import_explorer::dword(&key, "NukeOnDelete"),
        crate::import_explorer::dword(&key, "MaxCapacity"),
    ))
}

/// The bin's own settings for a volume: not turned off ("Don't move files to the Recycle Bin"), and its size (MB)
/// not under the file's. A volume with no settings yet has the defaults: on.
fn bin_holds(nuke_on_delete: Option<u32>, max_mb: Option<u32>, size: u64) -> bool {
    nuke_on_delete.unwrap_or(0) == 0 && max_mb.is_none_or(|mb| size <= u64::from(mb) << 20)
}

fn confirms_recycle() -> bool {
    let mut ss = SHELLSTATEA::default();
    unsafe { SHGetSetSettings(Some(&mut ss), SSF_NOCONFIRMRECYCLE, false) };
    // fNoConfirmRecycle is bit 2 of the packed bitfield.
    let bits = { ss._bitfield1 };
    bits & 4 == 0
}

fn item(path: &str) -> Result<IShellItem> {
    unsafe { SHCreateItemFromParsingName(&HSTRING::from(path), None) }
}

/// Folders opened by `item_in`, by path as given: `Docs` and `docs` can be two folders.
pub type Folders = HashMap<String, Option<IShellFolder>>;

/// The item at file system `path` as its folder and its child, each folder opened once in `folders`: a whole path
/// parsed costs about 2 ms (every folder on the way is read), a name in an open folder about 40 us.
pub fn item_in(folders: &mut Folders, path: &str) -> Option<ShellItem> {
    let p = Path::new(path);
    let (dir, name) = (p.parent()?.to_string_lossy(), p.file_name()?);
    let folder = folders
        .entry(dir.to_string())
        .or_insert_with(|| ShellFolder::parse(&dir).ok().map(|f| f.folder))
        .clone()?;
    let mut child = std::ptr::null_mut();
    unsafe {
        folder.ParseDisplayName(
            HWND::default(),
            None,
            &HSTRING::from(name),
            None,
            &mut child,
            std::ptr::null_mut(),
        )
    }
    .ok()?;
    Some(ShellItem {
        parent: folder,
        pidl: unsafe { Pidl::from_raw(child) },
    })
}

/// `item`, through `item_in`'s open folders.
fn shell_item(folders: &mut Folders, path: &str) -> Result<IShellItem> {
    match item_in(folders, path) {
        Some(i) => unsafe { SHCreateItemWithParent(None, &i.parent, i.pidl.as_ptr()) },
        None => item(path),
    }
}

fn name_of(i: &IShellItem) -> String {
    unsafe { i.GetDisplayName(SIGDN_DESKTOPABSOLUTEPARSING) }
        .map(|p| unsafe { take_cotaskmem_string(p) })
        .unwrap_or_default()
}

fn file_name(p: &str) -> String {
    Path::new(p)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

// Arc<Mutex<..>>, not Rc<RefCell<..>>: 0.101's #[implement] requires the sink object to be Send + Sync.
type Pairs = Arc<Mutex<Vec<(String, String)>>>;

/// One item the copy engine reported (`copy_into`): the item as queued, its copy (None for none), the engine's result.
pub type Copied = (String, Option<String>, HRESULT);

/// Each rename the shell reported, in the order it ran: the item as queued (its shell name), its id read right then
/// (a later rename of its folder leaves the new path stale), its new file name, and the result.
type Ran = Arc<Mutex<Vec<(String, Option<Id>, String, HRESULT)>>>;

/// Collects (original, Recycle Bin item) of every successful delete and each rename in `ran`, and refuses to rename,
/// move or delete an item listed in `expect` (path, id) that is no longer that item: the shell's confirmation leaves
/// time to swap it.
#[implement(IFileOperationProgressSink)]
#[derive(Default)]
struct Sink {
    got: Pairs,
    ran: Ran,
    expect: Vec<(String, Id)>,
    copied: Arc<Mutex<Vec<Copied>>>,
    /// A sync's copies and moves as they ran: (source, the item made, true for a move), or the failure.
    made: Made,
    /// Set to cancel a sync: the next item is refused, with every one after it.
    stop: Option<&'static AtomicBool>,
}

type Made = Arc<Mutex<Vec<(String, std::result::Result<String, HRESULT>, bool)>>>;

impl Sink_Impl {
    fn stopped(&self) -> Result<()> {
        // Tests stop a run after a set number of items, as a person's Stop between two items would.
        #[cfg(test)]
        if let Some(s) = self.stop
            && tests::trip_after() > 0
            && lock(&self.made).len() >= tests::trip_after()
        {
            s.store(true, Ordering::Relaxed);
        }
        if self.stop.is_some_and(|s| s.load(Ordering::Relaxed)) {
            Err(COPYENGINE_E_USER_CANCELLED.into())
        } else {
            Ok(())
        }
    }

    fn post(&self, item: Ref<IShellItem>, hr: HRESULT, created: Ref<IShellItem>, moved: bool) {
        let from = item.as_ref().map(name_of).unwrap_or_default();
        // The shell reports a same-volume move as DONT_PROCESS_CHILDREN.
        // A successful Skip or Merge can name an existing target which Undo must never own.
        let made = crate::verify::made(hr)
            || moved && hr == windows::Win32::UI::Shell::COPYENGINE_S_DONT_PROCESS_CHILDREN;
        let to = created.as_ref().map(name_of).filter(|_| made).ok_or(hr);
        lock(&self.made).push((from, to, moved));
    }

    /// The engine's own Cancel code: no error box. The docs say an error from a Pre callback cancels this item and
    /// every one after it in the same operation.
    fn check(&self, item: &Ref<IShellItem>) -> Result<()> {
        let Some(i) = item.as_ref() else {
            return Ok(());
        };
        let p = name_of(i);
        match self.expect.iter().find(|(e, _)| e.eq_ignore_ascii_case(&p)) {
            Some((_, id)) if id_of(&p) != Some(*id) => Err(COPYENGINE_E_USER_CANCELLED.into()),
            _ => Ok(()),
        }
    }

    /// `check`, and a rename or move back must find its target name free, as it was when the undo started: the
    /// engine calls this before its Replace or Skip dialog, and a swap made while that dialog waits is never seen.
    fn check_to(&self, item: Ref<IShellItem>, folder: Option<String>, name: &PCWSTR) -> Result<()> {
        self.check(&item)?;
        let Some(i) = item.as_ref() else {
            return Ok(());
        };
        let own = name_of(i);
        let dir = folder.unwrap_or_else(|| {
            Path::new(&own)
                .parent()
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_default()
        });
        let name = if name.is_null() {
            file_name(&own)
        } else {
            unsafe { name.to_string() }.unwrap_or_default()
        };
        let target = Path::new(&dir).join(name);
        // A rename that only changes case targets the item itself.
        let itself = target.to_string_lossy().eq_ignore_ascii_case(&own);
        if !self.expect.is_empty() && !itself && target.exists() {
            Err(COPYENGINE_E_USER_CANCELLED.into())
        } else {
            Ok(())
        }
    }
}

impl IFileOperationProgressSink_Impl for Sink_Impl {
    fn StartOperations(&self) -> Result<()> {
        Ok(())
    }
    fn FinishOperations(&self, _: HRESULT) -> Result<()> {
        Ok(())
    }
    fn PreRenameItem(&self, _: u32, item: Ref<IShellItem>, name: &PCWSTR) -> Result<()> {
        self.check_to(item, None, name)
    }
    fn PostRenameItem(
        &self,
        _: u32,
        item: Ref<IShellItem>,
        _: &PCWSTR,
        hr: HRESULT,
        created: Ref<IShellItem>,
    ) -> Result<()> {
        // `created` is the renamed item under the name it really got.
        let to = created.as_ref().map(name_of).unwrap_or_default();
        let id = if hr.is_ok() && !to.is_empty() {
            id_of(&to)
        } else {
            None
        };
        lock(&self.ran).push((
            item.as_ref().map(name_of).unwrap_or_default(),
            id,
            file_name(&to),
            hr,
        ));
        Ok(())
    }
    fn PreMoveItem(
        &self,
        _: u32,
        item: Ref<IShellItem>,
        folder: Ref<IShellItem>,
        name: &PCWSTR,
    ) -> Result<()> {
        self.stopped()?;
        self.check_to(item, folder.as_ref().map(name_of), name)
    }
    fn PostMoveItem(
        &self,
        _: u32,
        item: Ref<IShellItem>,
        _: Ref<IShellItem>,
        _: &PCWSTR,
        hr: HRESULT,
        created: Ref<IShellItem>,
    ) -> Result<()> {
        self.post(item, hr, created, true);
        Ok(())
    }
    fn PreCopyItem(
        &self,
        _: u32,
        _: Ref<IShellItem>,
        _: Ref<IShellItem>,
        _: &PCWSTR,
    ) -> Result<()> {
        self.stopped()
    }
    fn PostCopyItem(
        &self,
        _: u32,
        item: Ref<IShellItem>,
        _: Ref<IShellItem>,
        _: &PCWSTR,
        hr: HRESULT,
        created: Ref<IShellItem>,
    ) -> Result<()> {
        // `created` is the copy under the name it really got.
        lock(&self.copied).push((
            item.as_ref().map(name_of).unwrap_or_default(),
            created.as_ref().map(name_of),
            hr,
        ));
        self.post(item, hr, created, false);
        Ok(())
    }
    fn PreDeleteItem(&self, _: u32, item: Ref<IShellItem>) -> Result<()> {
        self.check(&item)
    }
    fn PostDeleteItem(
        &self,
        _: u32,
        item: Ref<IShellItem>,
        hr: HRESULT,
        created: Ref<IShellItem>,
    ) -> Result<()> {
        // `created` is the item now in the Recycle Bin, and null when the delete was permanent.
        if let (true, Some(i), Some(c)) = (hr.is_ok(), item.as_ref(), created.as_ref()) {
            lock(&self.got).push((name_of(i), name_of(c)));
        }
        Ok(())
    }
    fn PreNewItem(&self, _: u32, _: Ref<IShellItem>, _: &PCWSTR) -> Result<()> {
        Ok(())
    }
    fn PostNewItem(
        &self,
        _: u32,
        _: Ref<IShellItem>,
        _: &PCWSTR,
        _: &PCWSTR,
        _: u32,
        _: HRESULT,
        _: Ref<IShellItem>,
    ) -> Result<()> {
        Ok(())
    }
    fn UpdateProgress(&self, _: u32, _: u32) -> Result<()> {
        Ok(())
    }
    fn ResetTimer(&self) -> Result<()> {
        Ok(())
    }
    fn PauseTimer(&self) -> Result<()> {
        Ok(())
    }
    fn ResumeTimer(&self) -> Result<()> {
        Ok(())
    }
}

/// Copies `sources` into folder `dest` in one IFileOperation, with the shell's progress, conflict and error UI, and
/// returns each item the copy engine reported (`PostCopyItem`), a folder's files one by one: the item as queued, its
/// copy under the name it really got ("x (2).txt" after Keep both; None when there is none) and the engine's result
/// (a skip is a success code too). A cancel stops it; what ran until then is still returned. `quiet` shows no UI
/// and replaces on a conflict (tests).
pub fn copy_into(hwnd: HWND, sources: &[String], dest: &str, quiet: bool) -> Vec<Copied> {
    // A copy into its own folder gets a new name, as the shell's Paste gives it ("x - Copy.txt"), not a conflict.
    let own = sources.iter().all(|s| {
        Path::new(s)
            .parent()
            .is_some_and(|p| p.to_string_lossy().eq_ignore_ascii_case(dest.trim_end_matches('\\')))
    });
    let flags = if quiet { FOF_NO_UI } else { shown_flags() }
        | if own {
            FOF_RENAMEONCOLLISION
        } else {
            FILEOPERATION_FLAGS(0)
        };
    let copied: Arc<Mutex<Vec<Copied>>> = Arc::default();
    let go = || -> Result<()> {
        unsafe {
            let op: IFileOperation = CoCreateInstance(&FileOperation, None, CLSCTX_INPROC_SERVER)?;
            op.SetOperationFlags(flags)?;
            if !hwnd.is_invalid() {
                op.SetOwnerWindow(hwnd)?;
            }
            let sink: IFileOperationProgressSink = Sink {
                copied: copied.clone(),
                ..Default::default()
            }
            .into();
            let cookie = op.Advise(&sink)?;
            let to = item(dest)?;
            let queued = sources
                .iter()
                .filter_map(|p| item(p).ok())
                .try_for_each(|i| op.CopyItem(&i, &to, None, None::<&IFileOperationProgressSink>));
            let done = queued.and_then(|_| {
                before_perform();
                op.PerformOperations()
            });
            let _ = op.Unadvise(cookie);
            done
        }
    };
    let _ = go();
    std::mem::take(&mut *lock(&copied))
}

/// Sends `paths` to the Recycle Bin through IFileOperation (never a permanent delete without the shell's warning);
/// returns (original, bin item) of what went. `quiet` shows no UI (tests).
pub fn recycle(hwnd: HWND, paths: &[String], quiet: bool) -> Vec<(String, String)> {
    recycle_expecting(hwnd, paths, Vec::new(), quiet)
}

/// `recycle`, refusing (with every item after it) an item of `expect` that is no longer the one recorded.
fn recycle_expecting(
    hwnd: HWND,
    paths: &[String],
    expect: Vec<(String, Id)>,
    quiet: bool,
) -> Vec<(String, String)> {
    if paths.is_empty() {
        return Vec::new();
    }
    let got: Pairs = Arc::default();
    let go = || -> Result<()> {
        unsafe {
            let op: IFileOperation = CoCreateInstance(&FileOperation, None, CLSCTX_INPROC_SERVER)?;
            // The bin takes no path over MAX_PATH: the shell then deletes for good, and with the confirmation off it
            // does so without its nuke warning. Such a delete always asks (#34).
            let ask = confirms_recycle() || paths.iter().any(|p| too_long_to_recycle(p));
            op.SetOperationFlags(if quiet {
                FOF_NO_UI | FOF_ALLOWUNDO | FOFX_RECYCLEONDELETE
            } else {
                recycle_flags(ask)
            })?;
            if !hwnd.is_invalid() {
                op.SetOwnerWindow(hwnd)?;
            }
            let sink: IFileOperationProgressSink = Sink {
                got: got.clone(),
                expect,
                ..Default::default()
            }
            .into();
            let cookie = op.Advise(&sink)?;
            // A path gone meanwhile (a stale search result) is skipped, not a reason to delete none of the rest.
            let queued = paths
                .iter()
                .filter_map(|p| item(p).ok())
                .try_for_each(|i| op.DeleteItem(&i, None::<&IFileOperationProgressSink>));
            before_perform();
            // A cancel returns Err; what the sink saw is still recorded.
            let _ = queued.and_then(|_| op.PerformOperations());
            let _ = op.Unadvise(cookie);
        }
        Ok(())
    };
    let _ = go();
    lock(&got)
        .iter()
        .filter(|(o, _)| paths.iter().any(|p| p.eq_ignore_ascii_case(o)))
        .cloned()
        .collect()
}

/// One item of a sync: `from` goes into the folder `into` under its own name.
#[derive(Clone, Debug, PartialEq)]
pub enum Step {
    Copy {
        from: String,
        into: String,
    },
    Move {
        from: String,
        into: String,
    },
    /// `from` is newer than `old`, the file of the same name in `into`: `old` goes to the Recycle Bin first, so an
    /// undo brings it back, then `from` is copied into `into`.
    Replace {
        from: String,
        old: String,
        into: String,
    },
}

impl Step {
    pub fn from(&self) -> &str {
        match self {
            Step::Copy { from, .. } | Step::Move { from, .. } | Step::Replace { from, .. } => from,
        }
    }

    pub fn into(&self) -> &str {
        match self {
            Step::Copy { into, .. } | Step::Move { into, .. } | Step::Replace { into, .. } => into,
        }
    }
}

/// What a sync did besides its undo entry.
#[derive(Debug, Default, PartialEq)]
pub struct SyncReport {
    pub copied: usize,
    pub moved: usize,
    /// Replace steps done: the old file in the Recycle Bin, the newer one copied in its place.
    pub replaced: usize,
    /// Items the engine skipped or failed (the user's Skip in a conflict, an error, a path gone), with the HRESULT.
    pub failed: Vec<(String, HRESULT)>,
    pub cancelled: bool,
    /// Every copy the engine reported, as `copy_into` returns them (for Verify copies).
    pub copies: Vec<Copied>,
}

/// Runs `steps` with the shell's progress, conflict and error UI owned by `hwnd`, in two operations: the old files of
/// the Replace steps to the Recycle Bin, then every copy and move. The sink reports what each copy or move made;
/// returns the undo entry `[Recycled(old files), Created(every copy), Moved(every move)]`, which an undo walks newest
/// first (the copies go before the old files come back to their names), so one Ctrl+Z undoes the whole run, and the
/// report. `stop` cancels before the next item; what ran stays in the entry. A Replace whose old file did not go (a No
/// in the shell's confirmation, an error) is not copied; one whose copy then did not happen gets its old file back.
pub fn run_sync(
    hwnd: HWND,
    steps: &[Step],
    stop: Option<&'static AtomicBool>,
) -> (Vec<Op>, SyncReport) {
    run_sync_with(hwnd, steps, stop, false, &|| {})
}

/// `path` with every short 8.3 step spelled out (`C:\\PROGRA~1` as `C:\\Program Files`), as the copy engine
/// reports paths back. A path that is gone, or has no such step, stays as given.
fn long_path(path: &str) -> String {
    if !path.contains('~') {
        return path.to_string();
    }
    let mut buf = vec![0u16; 1024];
    // SAFETY: writes no more than the buffer holds, and says how much.
    let n = unsafe {
        windows::Win32::Storage::FileSystem::GetLongPathNameW(&HSTRING::from(path), Some(&mut buf))
    } as usize;
    if n == 0 || n > buf.len() {
        path.to_string()
    } else {
        String::from_utf16_lossy(&buf[..n])
    }
}

/// What tells a reported item from a requested one: the long spelling, in lowercase ASCII.
fn long_key(path: &str) -> String {
    long_path(path).to_ascii_lowercase()
}

/// Whether `from` is still newer than `old` (beyond FAT's two seconds), both files: what a Replace was planned on.
fn still_newer(from: &str, old: &str) -> bool {
    let at = |p: &str| {
        std::fs::symlink_metadata(p)
            .ok()
            .filter(|m| m.is_file())
            .and_then(|m| m.modified().ok())
    };
    match (at(from), at(old)) {
        (Some(f), Some(o)) => {
            f.duration_since(o).is_ok_and(|d| d > std::time::Duration::from_secs(2))
        }
        _ => false,
    }
}

/// `run_sync`; `quiet` shows no UI (tests), `between` runs after the old files went and before the copies (tests).
fn run_sync_with(
    hwnd: HWND,
    steps: &[Step],
    stop: Option<&'static AtomicBool>,
    quiet: bool,
    between: &dyn Fn(),
) -> (Vec<Op>, SyncReport) {
    let mut report = SyncReport::default();
    if steps.is_empty() {
        return (Vec::new(), report);
    }
    let stopped = || stop.is_some_and(|s| s.load(Ordering::Relaxed));
    // The old files go first, each only while it is still what the plan saw (older than its replacement). One the
    // Recycle Bin cannot take stays: its copy replaces it in place, after the shell's own Replace question. Deleted
    // first, for good, it left its name with no file whenever the copy then failed or was stopped.
    // In place is known by the source: the engine reports the copy under whatever spelling it likes (a short 8.3
    // path past MAX_PATH, the source's letter case).
    let (mut olds, mut in_place) = (Vec::new(), HashSet::new());
    for st in steps {
        if let Step::Replace { from, old, .. } = st {
            if !still_newer(from, old) {
                report.failed.push((from.clone(), E_ABORT));
            } else if bin_takes(old) {
                olds.push(old.clone());
            } else {
                in_place.insert(long_key(from));
            }
        }
    }
    let recycled = if stopped() {
        Vec::new()
    } else {
        recycle(hwnd, &olds, quiet)
    };
    between();
    // A Replace whose old file went to the bin is copied only once that file is gone from its name; else the copy
    // would meet it in a conflict whose Replace has no undo.
    let mut run: Vec<Step> = Vec::new();
    for st in steps {
        match st {
            // Checked again: the Recycle Bin's question above may have stayed open while the old file was saved.
            Step::Replace { from, old, into } if in_place.contains(&long_key(from)) => {
                if still_newer(from, old) {
                    run.push(Step::Copy {
                        from: from.clone(),
                        into: into.clone(),
                    });
                } else {
                    report.failed.push((from.clone(), E_ABORT));
                }
            }
            Step::Replace { from, old, into } if olds.contains(old) => {
                if Path::new(old).exists() || stopped() {
                    report.failed.push((from.clone(), E_ABORT));
                } else {
                    run.push(Step::Copy {
                        from: from.clone(),
                        into: into.clone(),
                    });
                }
            }
            Step::Replace { .. } => {}
            other => run.push(other.clone()),
        }
    }
    // Taken now, while every source is where the step says: a path may spell a folder by its short name, and the
    // engine reports the long one.
    let requested: HashSet<_> = run.iter().map(|s| long_key(s.from())).collect();
    let replaces: HashSet<_> = steps
        .iter()
        .filter(|s| matches!(s, Step::Replace { .. }))
        .map(|s| long_key(s.from()))
        .collect();
    let made: Made = Arc::default();
    let copied: Arc<Mutex<Vec<Copied>>> = Arc::default();
    // A copy into its own folder gets a new name, as in `copy_into`.
    let own = run.iter().any(|s| matches!(s, Step::Copy { from, into } if Path::new(from).parent().is_some_and(|p| p.to_string_lossy().eq_ignore_ascii_case(into.trim_end_matches('\\')))));
    let flags = if quiet { FOF_NO_UI } else { shown_flags() }
        | if own {
            FOF_RENAMEONCOLLISION
        } else {
            FILEOPERATION_FLAGS(0)
        };
    let mut go = || -> Result<()> {
        if run.is_empty() {
            return Ok(());
        }
        unsafe {
            let op: IFileOperation = CoCreateInstance(&FileOperation, None, CLSCTX_INPROC_SERVER)?;
            op.SetOperationFlags(flags)?;
            if !hwnd.is_invalid() {
                op.SetOwnerWindow(hwnd)?;
            }
            let sink: IFileOperationProgressSink = Sink {
                made: made.clone(),
                copied: copied.clone(),
                stop,
                ..Default::default()
            }
            .into();
            let cookie = op.Advise(&sink)?;
            for st in &run {
                // A source gone since (a stale row) is reported and skipped, not a reason to run none of the rest.
                let queued = item(st.from()).and_then(|f| {
                    let to = item(st.into())?;
                    match st {
                        Step::Move { .. } => {
                            op.MoveItem(&f, &to, None, None::<&IFileOperationProgressSink>)
                        }
                        _ => op.CopyItem(&f, &to, None, None::<&IFileOperationProgressSink>),
                    }
                });
                if let Err(e) = queued {
                    report.failed.push((st.from().to_string(), e.code()));
                }
            }
            before_perform();
            let done = op.PerformOperations();
            report.cancelled = done.is_err()
                && (op.GetAnyOperationsAborted().is_ok_and(|b| b.as_bool()) || stopped());
            let _ = op.Unadvise(cookie);
        }
        Ok(())
    };
    let _ = go();
    report.cancelled |= stopped();
    // The engine also reports each item inside a copied folder: only the steps' own sources count.
    let (mut copies, mut moves) = (Vec::new(), Vec::new());
    let mut done_from = HashSet::new();
    for (from, to, moved) in std::mem::take(&mut *lock(&made)) {
        if !requested.contains(&long_key(&from)) {
            continue;
        }
        match to {
            Ok(to) if moved => moves.push((from, to)),
            Ok(to) => {
                let from = long_key(&from);
                report.replaced += usize::from(replaces.contains(&from));
                report.copied += usize::from(!replaces.contains(&from));
                // A file replaced in place is not Undo's: it could only delete the newer file, never bring the old
                // one back.
                if !in_place.contains(&from) {
                    copies.push(to);
                }
                done_from.insert(from);
            }
            Err(hr) => report.failed.push((from, hr)),
        }
    }
    // An old file whose replacement was not copied (stopped, skipped, failed) comes back now: a sync never leaves a
    // name without the file it had.
    let mut kept = Vec::new();
    let mut orphans = Vec::new();
    let replaced: HashSet<_> = steps
        .iter()
        .filter_map(|s| match s {
            Step::Replace { from, old, .. } if done_from.contains(&long_key(from)) => {
                Some(long_key(old))
            }
            _ => None,
        })
        .collect();
    for (orig, bin) in recycled {
        if replaced.contains(&long_key(&orig)) {
            kept.push((orig, bin))
        } else {
            orphans.push((orig, bin))
        }
    }
    let back = restore(hwnd, &orphans);
    // One that could not be put back stays in the entry, so Ctrl+Z can still try.
    kept.extend(
        orphans
            .into_iter()
            .filter(|(o, _)| !back.iter().any(|b| b.eq_ignore_ascii_case(o))),
    );
    report.moved = moves.len();
    report.copies = std::mem::take(&mut *lock(&copied));
    let seen: HashSet<_> = report.copies.iter().map(|c| long_key(&c.0)).collect();
    // A copy the engine never reported (cancelled before it, or gone): not verified, never left out (as a Paste).
    for s in &run {
        if let Step::Copy { from, .. } = s
            && !seen.contains(&long_key(from))
        {
            report.copies.push((from.clone(), None, E_ABORT));
        }
    }
    let ops = [Op::Recycled(kept), Op::created(copies), Op::moved(moves)]
        .into_iter()
        .filter(Op::recordable)
        .collect();
    (ops, report)
}

/// The new file name of each of `items` (path, is a folder), in order, for a rename of all of them to `stem`:
/// `stem (1).ext`, `stem (2).ext`... Each item keeps its own extension (a folder has none; the extension starts at
/// the last dot, never a leading one). A number whose name is taken in the item's folder (`taken` lists the
/// lowercase names there, read once per folder) or already given to another item is skipped; an item's own name is
/// not taken for itself.
pub fn rename_names(
    items: &[(String, bool)],
    stem: &str,
    taken: impl Fn(&str) -> HashSet<String>,
) -> Vec<String> {
    let mut folders: std::collections::HashMap<String, HashSet<String>> = Default::default();
    let mut given: HashSet<(String, String)> = Default::default();
    let mut n = 0;
    items
        .iter()
        .map(|(path, folder)| {
            let own = file_name(path);
            let dir = Path::new(path)
                .parent()
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_default();
            let key = dir.to_lowercase();
            let ext = match own.rfind('.') {
                Some(i) if i > 0 && !folder => &own[i..],
                _ => "",
            };
            let names = folders.entry(key.clone()).or_insert_with(|| taken(&dir));
            loop {
                n += 1;
                let name = format!("{stem} ({n}){ext}");
                let low = name.to_lowercase();
                let free = !names.contains(&low) || low == own.to_lowercase();
                if free && given.insert((key.clone(), low)) {
                    break name;
                }
            }
        })
        .collect()
}

/// What `rename_batch` did. `done`: (from, to) of each rename in the order the shell ran them, `to` where the item is
/// now (a child renamed before its folder is under the folder's new name). `ops`: one undo entry, each op with the
/// paths it ran on. `why`: why the shell did nothing or stopped, None for the user's own cancel and for what the shell
/// already said in its own dialog.
#[derive(Debug, Default)]
pub struct Renamed {
    pub done: Vec<(String, String)>,
    pub ops: Vec<Op>,
    pub why: Option<Error>,
}

/// Renames `items` (path, new file name) in one IFileOperation, so one undo entry can hold them all. `quiet` shows no
/// UI (tests). Renames none when any new name is not a plain file name (RenameItem takes `..\x` or `sub\x` as a
/// move), is a device name (`con.x (1).txt` is CON to Windows 10), or is too long.
pub fn rename_batch(hwnd: HWND, items: &[(String, String)], quiet: bool) -> Renamed {
    let mut r = Renamed::default();
    if items.is_empty() || !items.iter().all(|(_, n)| crate::item::is_file_name(n)) {
        return r;
    }
    if items.iter().any(|(_, n)| crate::archive::is_device_name(n)) {
        r.why = Some(ERROR_INVALID_NAME.to_hresult().into());
        return r;
    }
    // RenameItem refuses a name over the file system's 255 units with a misleading "data area too small".
    if items.iter().any(|(_, n)| n.encode_utf16().count() > 255) {
        r.why = Some(ERROR_FILENAME_EXCED_RANGE.to_hresult().into());
        return r;
    }
    // Deepest first, list order kept within a depth: a child goes while its folder still has the name it was queued
    // under.
    let depth = |p: &str| Path::new(p).components().count();
    let mut plan: Vec<&(String, String)> = items.iter().collect();
    plan.sort_by_key(|(p, _)| std::cmp::Reverse(depth(p)));
    // All in one folder (or one depth): no item is inside another.
    let flat = plan.first().zip(plan.last()).is_none_or(|(a, b)| depth(&a.0) == depth(&b.0));
    let ran: Ran = Arc::default();
    // The shell's name of each queued item (lowercase) to its path as given: it reports long paths in another form.
    let mut queued_as: HashMap<String, &str> = HashMap::new();
    let mut aborted = false;
    let mut go = || -> Result<()> {
        unsafe {
            let op: IFileOperation = CoCreateInstance(&FileOperation, None, CLSCTX_INPROC_SERVER)?;
            // FOF_RENAMEONCOLLISION is what keeps a name taken since it was planned from being replaced.
            op.SetOperationFlags(if quiet {
                FOF_NO_UI | FOF_ALLOWUNDO | FOF_RENAMEONCOLLISION
            } else {
                shown_flags() | FOF_RENAMEONCOLLISION
            })?;
            if !hwnd.is_invalid() {
                op.SetOwnerWindow(hwnd)?;
            }
            // `expect` stays empty: with it set the sink cancels every item after a name that is taken.
            let sink: IFileOperationProgressSink = Sink {
                ran: ran.clone(),
                ..Default::default()
            }
            .into();
            let cookie = op.Advise(&sink)?;
            let mut folders = Folders::new();
            let queued = plan
                .iter()
                .filter_map(|(p, n)| shell_item(&mut folders, p).ok().map(|i| (i, p, n)))
                .try_for_each(|(i, p, n)| {
                    queued_as.insert(name_of(&i).to_lowercase(), p);
                    op.RenameItem(
                        &i,
                        &HSTRING::from(n.as_str()),
                        None::<&IFileOperationProgressSink>,
                    )
                });
            before_perform();
            let done = queued.and_then(|_| {
                let done = op.PerformOperations();
                aborted = op.GetAnyOperationsAborted().is_ok_and(|a| a.as_bool());
                done
            });
            let _ = op.Unadvise(cookie);
            done
        }
    };
    let result = go();
    let ran = std::mem::take(&mut *lock(&ran));
    r.why = why_not(result, aborted || ran.iter().any(|x| x.3.is_err()));
    // Only the queued items reach the sink, so what it saw is what happened.
    for (shell, id, name, hr) in ran {
        if hr.is_err() || name.is_empty() {
            continue;
        }
        let from = queued_as.get(&shell.to_lowercase()).map_or(shell, |p| p.to_string());
        let to = Path::new(&from).with_file_name(&name).to_string_lossy().into_owned();
        r.ops.extend(id.map(|id| Op::Rename {
            from: from.clone(),
            to: to.clone(),
            id,
        }));
        r.done.push((from, to));
    }
    // shortcut: quadratic over items of mixed depths (search results), upgrade to a sorted pass if that ever gets slow.
    for i in (0..r.done.len()).filter(|_| !flat) {
        for j in i + 1..r.done.len() {
            if let Some(p) = under(&r.done[i].1, &r.done[j].0, &r.done[j].1) {
                r.done[i].1 = p;
            }
        }
    }
    r
}

/// `rename_batch` for renames that may swap or chain names (`rename::steps`): the items whose new name another of them
/// holds go through a temporary name first, in a second IFileOperation. Every rename as it ran is in `ops`, one undo
/// entry that unwinds in the same steps; `done` has each item's (path, where it is now). When the first step stops
/// short, the second does not run: what moved stays under its temporary name until Ctrl+Z.
pub fn rename_steps(hwnd: HWND, items: &[(String, String)], quiet: bool) -> Renamed {
    let (first, then) = crate::rename::steps(items, |p| Path::new(p).exists());
    let mut r = rename_batch(hwnd, &first, quiet);
    if then.is_empty() || r.why.is_some() || r.done.len() < first.len() {
        return r;
    }
    // From where the first step put each one (the shell may have numbered a name taken meanwhile).
    let second: Vec<(String, String)> = then
        .into_iter()
        .filter_map(|(p, n)| {
            r.done
                .iter()
                .find(|(f, _)| f.eq_ignore_ascii_case(&p))
                .map(|(_, at)| (at.clone(), n))
        })
        .collect();
    let r2 = rename_batch(hwnd, &second, quiet);
    for (_, at) in &mut r.done {
        if let Some((_, to)) = r2.done.iter().find(|(f, _)| f.eq_ignore_ascii_case(at)) {
            *at = to.clone();
        }
    }
    r.ops.extend(r2.ops);
    r.why = r2.why;
    r
}

/// `rename_batch`'s (from, to) pairs.
#[cfg(test)]
fn rename_all(hwnd: HWND, items: &[(String, String)], quiet: bool) -> Vec<(String, String)> {
    rename_batch(hwnd, items, quiet).done
}

/// Why a rename did nothing or stopped, worth a message: None when it ran, for the user's own cancel, and when the
/// shell already showed why in its own dialog (`shown`).
fn why_not(r: Result<()>, shown: bool) -> Option<Error> {
    r.err().filter(|e| {
        !shown
            && e.code() != COPYENGINE_E_USER_CANCELLED
            && e.code() != ERROR_CANCELLED.to_hresult()
    })
}

/// `p` with its folder `from` (an ancestor) replaced by `to`; None when `from` is not one of its folders.
fn under(p: &str, from: &str, to: &str) -> Option<String> {
    p.get(..from.len()).filter(|h| h.eq_ignore_ascii_case(from))?;
    let rest = p.get(from.len()..).filter(|r| r.starts_with('\\'))?;
    Some(format!("{to}{rest}"))
}

/// Puts Recycle Bin items back with the bin's "undelete" verb; returns the originals invoked. Never onto a name that is taken.
fn restore(hwnd: HWND, pairs: &[(String, String)]) -> Vec<String> {
    let want: Vec<&(String, String)> =
        pairs.iter().filter(|(o, _)| !Path::new(o).exists()).collect();
    if want.is_empty() {
        return Vec::new();
    }
    let Ok(bin) = ShellFolder::parse(RECYCLE_BIN) else {
        return Vec::new();
    };
    let Ok(items) = bin.enumerate() else {
        return Vec::new();
    };
    let picked: Vec<(&ShellItem, &str)> = items
        .iter()
        .filter_map(|i| {
            want.iter()
                .find(|(_, b)| b.eq_ignore_ascii_case(&i.parsing_name()))
                .map(|(o, _)| (i, o.as_str()))
        })
        .collect();
    if picked.is_empty() {
        return Vec::new();
    }
    let its: Vec<&ShellItem> = picked.iter().map(|p| p.0).collect();
    // invoke_verb runs "undelete" synchronously (CMIC_MASK_NOASYNC): see there.
    if ContextMenu::for_items(&bin, &its, hwnd)
        .and_then(|m| m.invoke_verb(hwnd, "undelete", false))
        .is_err()
    {
        return Vec::new();
    }
    // A bin that still restores on a thread of its own gets 2 s, so redo can identify what came back.
    for _ in 0..40 {
        if picked.iter().all(|p| Path::new(p.1).exists()) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    for (i, o) in &picked {
        drop_record(&i.parsing_name(), o);
    }
    picked.iter().map(|p| p.1.to_string()).collect()
}

/// The undelete verb run outside Explorer moves the item's $R file back but leaves its $I record in the bin, hidden
/// and never cleaned up. Removes that record once the item is back at `original` and the record names it.
fn drop_record(bin_item: &str, original: &str) {
    let Some(i) = record_of(bin_item) else { return };
    if Path::new(bin_item).exists() || !Path::new(original).exists() {
        return;
    }
    if std::fs::read(&i)
        .ok()
        .and_then(|b| record_path(&b))
        .is_some_and(|p| p.eq_ignore_ascii_case(original))
    {
        let _ = std::fs::remove_file(&i);
    }
}

/// The $I record beside a bin item's $R file.
fn record_of(bin_item: &str) -> Option<std::path::PathBuf> {
    let r = Path::new(bin_item);
    let rest = r.file_name()?.to_str()?.strip_prefix("$R")?;
    Some(r.with_file_name(format!("$I{rest}")))
}

/// The original path a Recycle Bin $I record holds: version 2 is (version, size, time, length in UTF-16 units, the
/// path), version 1 a fixed MAX_PATH field after the same first three.
fn record_path(b: &[u8]) -> Option<String> {
    let u16s = |s: &[u8]| -> String {
        let w: Vec<u16> = s
            .as_chunks::<2>()
            .0
            .iter()
            .map(|&c| u16::from_le_bytes(c))
            .take_while(|&c| c != 0)
            .collect();
        String::from_utf16_lossy(&w)
    };
    match b.get(..8)? {
        [1, 0, 0, 0, 0, 0, 0, 0] => Some(u16s(b.get(24..24 + 520)?)),
        [2, 0, 0, 0, 0, 0, 0, 0] => {
            let n = u32::from_le_bytes(b.get(24..28)?.try_into().ok()?) as usize;
            Some(u16s(b.get(28..28 + n.checked_mul(2)?)?))
        }
        _ => None,
    }
}

/// One IFileOperation: `add` queues the work on the item at `path`, which must still be item `id` when the shell
/// acts on it. `quiet` shows no UI (tests).
fn run(
    hwnd: HWND,
    quiet: bool,
    path: &str,
    id: Id,
    add: impl FnOnce(&IFileOperation) -> Result<()>,
) -> Result<()> {
    unsafe {
        let op: IFileOperation = CoCreateInstance(&FileOperation, None, CLSCTX_INPROC_SERVER)?;
        op.SetOperationFlags(if quiet { FOF_NO_UI } else { shown_flags() })?;
        if !hwnd.is_invalid() {
            op.SetOwnerWindow(hwnd)?;
        }
        let sink: IFileOperationProgressSink = Sink {
            expect: vec![(path.to_string(), id)],
            ..Default::default()
        }
        .into();
        let cookie = op.Advise(&sink)?;
        let done = add(&op).and_then(|_| {
            before_perform();
            op.PerformOperations()
        });
        let _ = op.Unadvise(cookie);
        done
    }
}

#[cfg(test)]
thread_local! {
    /// Runs once between queueing and PerformOperations: where a test swaps the item.
    static BEFORE_PERFORM: RefCell<Option<Box<dyn FnOnce()>>> = RefCell::new(None);
}

fn before_perform() {
    #[cfg(test)]
    if let Some(f) = BEFORE_PERFORM.with(|b| b.borrow_mut().take()) {
        f();
    }
}

/// What a reversal did, for the opposite stack, and what it did not reach and can still be reversed, for the same
/// stack: when the shell refuses one swapped item it cancels the items after it in the same operation, and a cancel in
/// its dialog stops the rest too.
#[derive(Debug, Default, PartialEq)]
pub struct Reversed {
    pub done: Vec<Op>,
    pub left: Vec<Op>,
}

/// Performs the inverse of `entry` and returns what that did, as an entry for the opposite stack.
pub fn reverse(hwnd: HWND, entry: Vec<Op>) -> Vec<Op> {
    reverse_all(hwnd, entry).done
}

/// `reverse`, also returning what is still to reverse (`Log::finish` puts it back).
pub fn reverse_all(hwnd: HWND, entry: Vec<Op>) -> Reversed {
    reverse_both(hwnd, entry, false)
}

#[cfg(test)]
fn reverse_with(hwnd: HWND, entry: Vec<Op>, quiet: bool) -> Vec<Op> {
    reverse_both(hwnd, entry, quiet).done
}

fn reverse_both(hwnd: HWND, entry: Vec<Op>, quiet: bool) -> Reversed {
    let mut r = Reversed::default();
    let taken = entry.clone();
    let mut ops = entry.into_iter().rev().peekable();
    while let Some(op) = ops.next() {
        let (done, left) = match op {
            Op::Rename { .. } => {
                let renames = std::iter::once(op)
                    .chain(std::iter::from_fn(|| {
                        ops.next_if(|o| matches!(o, Op::Rename { .. }))
                    }))
                    .collect();
                renames_back(hwnd, renames, quiet)
            }
            op => reverse_op(hwnd, op, quiet),
        };
        r.done.extend(done);
        // Back in the entry's own order, which reverses newest first.
        r.left.splice(0..0, left);
    }
    // Nothing changed (a failure that would repeat, or a cancel): not put back, or the entry would sit on top for good.
    if r.left == taken {
        r.left.clear();
    }
    r
}

/// Renames `ops` (renames, newest first) back to their old names: those in a row whose item is still the one recorded
/// and whose old name is free go in one IFileOperation; then the next ones are read again, so a child whose folder just
/// came back is found. (what was done in the order it ran, what is left in the entry's order.)
fn renames_back(hwnd: HWND, ops: Vec<Op>, quiet: bool) -> (Vec<Op>, Vec<Op>) {
    // The item recorded is still the one at `to` (a path another item took since is never touched), and its old name
    // is free.
    let ready = |op: &Op| matches!(op, Op::Rename { from, to, id } if id_of(to) == Some(*id) && (!Path::new(from).exists() || from.eq_ignore_ascii_case(to)));
    let (mut done, mut left) = (Vec::new(), Vec::new());
    let mut ops = ops.into_iter().peekable();
    while ops.peek().is_some() {
        let batch: Vec<Op> = std::iter::from_fn(|| ops.next_if(ready)).collect();
        if batch.is_empty() {
            // Read again after the batch before it: still taken or swapped, so it stays as it is.
            ops.next();
            continue;
        }
        let (ran, stopped) = rename_back(hwnd, &batch, quiet);
        // In the order the shell ran them, each with the paths it ran on.
        done.extend(ran.iter().filter_map(|i| {
            batch.iter().find_map(|o| match o {
                Op::Rename { from, to, id } if id == i => Some(Op::Rename {
                    from: to.clone(),
                    to: from.clone(),
                    id: *id,
                }),
                _ => None,
            })
        }));
        // One refused (swapped while the shell ran) or cancelled can still be undone while it is still ours.
        left.extend(batch.into_iter().filter(|o| matches!(o, Op::Rename { from, to, id } if !ran.contains(id) && id_of(to) == Some(*id) && !Path::new(from).exists())));
        if stopped {
            left.extend(ops);
            break;
        }
    }
    left.reverse();
    (
        done.into_iter().filter(Op::recordable).collect(),
        left.into_iter().filter(Op::recordable).collect(),
    )
}

/// One IFileOperation renaming each of `ops` back, refusing an item that is no longer the one recorded or whose old
/// name was taken since; the ids the shell renamed, in the order it ran them, and whether it stopped (an error, a
/// refusal or a cancel). `quiet` shows no UI (tests).
fn rename_back(hwnd: HWND, ops: &[Op], quiet: bool) -> (Vec<Id>, bool) {
    let ran: Ran = Arc::default();
    let go = || -> Result<()> {
        unsafe {
            let op: IFileOperation = CoCreateInstance(&FileOperation, None, CLSCTX_INPROC_SERVER)?;
            op.SetOperationFlags(if quiet { FOF_NO_UI } else { shown_flags() })?;
            if !hwnd.is_invalid() {
                op.SetOwnerWindow(hwnd)?;
            }
            // Each expected under the shell's own name for it: the sink matches what the shell reports.
            let (mut expect, mut queue, mut folders) = (Vec::new(), Vec::new(), Folders::new());
            for o in ops {
                // One gone since it was read is left out, not a reason to rename none of the rest.
                if let Op::Rename { from, to, id } = o
                    && let Ok(i) = shell_item(&mut folders, to)
                {
                    expect.push((name_of(&i), *id));
                    queue.push((i, file_name(from)));
                }
            }
            let sink: IFileOperationProgressSink = Sink {
                ran: ran.clone(),
                expect,
                ..Default::default()
            }
            .into();
            let cookie = op.Advise(&sink)?;
            let done = queue
                .iter()
                .try_for_each(|(i, n)| {
                    op.RenameItem(
                        i,
                        &HSTRING::from(n.as_str()),
                        None::<&IFileOperationProgressSink>,
                    )
                })
                .and_then(|_| {
                    before_perform();
                    op.PerformOperations()
                });
            let _ = op.Unadvise(cookie);
            done
        }
    };
    let stopped = go().is_err();
    let ids = std::mem::take(&mut *lock(&ran))
        .into_iter()
        .filter(|x| x.3.is_ok())
        .filter_map(|x| x.1)
        .collect();
    (ids, stopped)
}

/// (what was done, what is left to do) for one op.
fn reverse_op(hwnd: HWND, op: Op, quiet: bool) -> (Vec<Op>, Vec<Op>) {
    let exists = |p: &str| Path::new(p).exists();
    // The item recorded is still the one at `p`: a path another item took since is never touched.
    let is = |p: &str, id: Id| id_of(p) == Some(id);
    let (out, left) = match op {
        op @ Op::Rename { .. } => return renames_back(hwnd, vec![op], quiet),
        // Put back by the window before it gets here; nothing on disk to reverse.
        Op::Tags(_) => return (Vec::new(), Vec::new()),
        Op::Created(made) => {
            let live: Vec<(String, Id)> = made.into_iter().filter(|(p, id)| is(p, *id)).collect();
            let paths: Vec<String> = live.iter().map(|(p, _)| p.clone()).collect();
            let gone = recycle_expecting(hwnd, &paths, live.clone(), quiet);
            // The swapped item fails `is` now and stays out; the ones the shell cancelled after it are still ours.
            let left = live
                .into_iter()
                .filter(|(p, id)| {
                    !gone.iter().any(|(o, _)| o.eq_ignore_ascii_case(p)) && is(p, *id)
                })
                .collect();
            (vec![Op::Recycled(gone)], vec![Op::Created(left)])
        }
        Op::Recycled(pairs) => {
            let back = restore(hwnd, &pairs);
            let left = pairs
                .into_iter()
                .filter(|(o, b)| {
                    !back.iter().any(|x| x.eq_ignore_ascii_case(o)) && !exists(o) && exists(b)
                })
                .collect();
            (vec![Op::created(back)], vec![Op::Recycled(left)])
        }
        Op::Moved(moves) => {
            let (mut done, mut left) = (Vec::new(), Vec::new());
            for (from, to, id) in moves.into_iter().filter(|(f, t, id)| is(t, *id) && !exists(f)) {
                let parent = Path::new(&from)
                    .parent()
                    .map(|p| p.to_string_lossy().into_owned())
                    .unwrap_or_default();
                let _ = run(hwnd, quiet, &to, id, |o| unsafe {
                    o.MoveItem(
                        &item(&to)?,
                        &item(&parent)?,
                        &HSTRING::from(file_name(&from)),
                        None::<&IFileOperationProgressSink>,
                    )
                });
                // Only a move that ran leaves `to` free: a refused one (the item was swapped) leaves it taken, whatever
                // appeared at `from` meanwhile. Not by id: a move to another volume gives the item a new one.
                if exists(&from) && !exists(&to) {
                    done.push((to, from));
                } else if is(&to, id) && !exists(&from) {
                    left.push((from, to, id));
                }
            }
            (vec![Op::moved(done)], vec![Op::Moved(left)])
        }
        Op::Transfer(sent) => {
            let (mut claimed, mut copies, mut moves) = (Vec::new(), Vec::new(), Vec::new());
            // One plan has one destination: read it once.
            let names = sent.first().map(|s| names_lower(&s.dest)).unwrap_or_default();
            for s in &sent {
                let Some(d) = landed(s, &names, &claimed) else {
                    continue;
                };
                claimed.push(d.clone());
                // The source itself landed: a move, even when something took its old path since (then the move back
                // is skipped). A copy only when the source is still there as planned; else neither is proven.
                if is_source(&d, &s.was) || !exists(&s.from) {
                    moves.push((s.from.clone(), d));
                } else if intact(&s.from, &s.was) {
                    copies.push(d);
                }
            }
            let (mut v, mut left) = reverse_op(hwnd, Op::created(copies), quiet);
            let (moved, moves_left) = reverse_op(hwnd, Op::moved(moves), quiet);
            v.extend(moved);
            left.extend(moves_left);
            (v, left)
        }
        Op::Home { keys, hid } => (vec![Op::Home { keys, hid: !hid }], Vec::new()),
    };
    // A reversal that did nothing is no entry.
    (
        out.into_iter().filter(Op::recordable).collect(),
        left.into_iter().filter(Op::recordable).collect(),
    )
}

#[cfg(test)]
#[path = "undo_tests.rs"]
mod tests;

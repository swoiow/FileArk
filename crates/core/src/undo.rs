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
mod tests {
    use super::*;
    use crate::com::ComInit;

    fn s(p: &str) -> String {
        p.to_string()
    }

    // Held by every test that runs the shell's file operations or the bin's undelete: one at a time, so the copy
    // engine's windows a test waits for, answers or closes (tests/common/dialogs.rs) are its own.
    use crate::com::SHELL_UI as SHELL;

    /// Takes `pairs` (original, bin item) back out of the user's Recycle Bin when the test ends, however it ends.
    struct OutOfBin(Vec<(String, String)>);
    impl Drop for OutOfBin {
        fn drop(&mut self) {
            restore(HWND::default(), &self.0);
        }
    }

    /// Declare it after the fixture: it runs first, while the folders to restore into still exist.
    fn out_of_bin(ops: &[Op]) -> OutOfBin {
        OutOfBin(
            ops.iter()
                .flat_map(|op| {
                    if let Op::Recycled(v) = op {
                        v.clone()
                    } else {
                        Vec::new()
                    }
                })
                .collect(),
        )
    }

    struct Fixture(std::path::PathBuf);
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn fixture(tag: &str) -> Fixture {
        let dir = std::env::temp_dir().join(format!("rexplorer-undo-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // The long spelling, as the engine reports paths back: a hosted runner's temp folder is `C:\Users\RUNNER~1\...`.
        Fixture(long_path(&dir.to_string_lossy()).into())
    }

    fn p(dir: &Path, n: &str) -> String {
        dir.join(n).to_string_lossy().into_owned()
    }

    /// A fixture with `src\x.txt` ("hello") and an empty `dst`: (fixture, source, dst folder).
    fn transfer_fixture(tag: &str) -> (Fixture, String, String) {
        let fx = fixture(tag);
        std::fs::create_dir_all(fx.0.join("src")).unwrap();
        std::fs::create_dir_all(fx.0.join("dst")).unwrap();
        let src = p(&fx.0, "src\\x.txt");
        std::fs::write(&src, "hello").unwrap();
        let dst = p(&fx.0, "dst");
        (fx, src, dst)
    }

    #[test]
    fn could_be_takes_the_shells_names_for_a_copy() {
        for n in ["x.txt", "X.TXT", "x (2).txt", "x - Copy.txt", "x - copia (3).txt"] {
            assert!(could_be(&n.to_lowercase(), "x.txt", false), "{n}");
        }
        for n in ["xy.txt", "x (2).doc", "x.txt.bak", "y.txt", "x final.txt"] {
            assert!(!could_be(&n.to_lowercase(), "x.txt", false), "{n}");
        }
        // A folder's dot is part of its name.
        assert!(could_be("a.b (2)", "a.b", true));
        assert!(!could_be("a (2).b", "a.b", true));
        assert!(!could_be("a.b backup", "a.b", true));
        assert!(could_be("makefile (2)", "makefile", false));
        assert!(could_be(".gitignore (2)", ".gitignore", false));
    }

    /// `landed` against its destination as it is now.
    fn landed_now(s: &Sent, claimed: &[String]) -> Option<String> {
        landed(s, &names_lower(&s.dest), claimed)
    }

    #[test]
    fn plan_transfer_reads_sources_and_taken_names() {
        let (fx, src, dst) = transfer_fixture("plan");
        std::fs::write(p(&fx.0, "dst\\x.txt"), "theirs").unwrap();
        std::fs::write(p(&fx.0, "dst\\y.txt"), "other").unwrap();
        let got = plan_transfer(&[src.clone(), p(&fx.0, "src\\gone.txt"), s("C:\\")], &dst);
        assert_eq!(got.len(), 1, "a gone source and a drive root give nothing");
        assert_eq!(
            (
                got[0].from.as_str(),
                got[0].dest.as_str(),
                got[0].taken.clone()
            ),
            (src.as_str(), dst.as_str(), vec![s("x.txt")])
        );
        assert!(matches!(got[0].was, Was::File(5, _, Some(_))));
        assert!(plan_transfer(&[src], &p(&fx.0, "missing")).is_empty());
    }

    #[test]
    fn plan_transfer_of_nothing_is_empty() {
        let (_fx, _, dst) = transfer_fixture("plan-none");
        assert!(plan_transfer(&[], &dst).is_empty());
        // Unreachable (TEST-NET-1): with no sources the folder is never read, so this returns at once.
        let at = std::time::Instant::now();
        assert!(plan_transfer(&[], r"\\192.0.2.1\share").is_empty());
        assert!(at.elapsed() < std::time::Duration::from_millis(500));
    }

    #[test]
    fn landed_finds_a_plain_copy_and_a_keep_both_copy() {
        let (fx, src, dst) = transfer_fixture("landed");
        let plan = plan_transfer(std::slice::from_ref(&src), &dst);
        std::fs::copy(&src, p(&fx.0, "dst\\x.txt")).unwrap();
        assert_eq!(landed_now(&plan[0], &[]), Some(p(&fx.0, "dst\\x.txt")));
        // "Keep both" (a Spanish Windows names a copy into its own folder "x - copia.txt"): the shell's name, not the planned one.
        let plan = plan_transfer(std::slice::from_ref(&src), &dst);
        std::fs::copy(&src, p(&fx.0, "dst\\x - copia.txt")).unwrap();
        assert_eq!(
            landed_now(&plan[0], &[]),
            Some(p(&fx.0, "dst\\x - copia.txt"))
        );
    }

    #[test]
    fn landed_refuses_what_it_cannot_prove() {
        let (fx, src, dst) = transfer_fixture("refuse");
        std::fs::write(p(&fx.0, "dst\\x.txt"), "theirs").unwrap();
        let plan = plan_transfer(std::slice::from_ref(&src), &dst);
        // Skip at the conflict: nothing new, and the file that was there is not ours.
        assert_eq!(landed_now(&plan[0], &[]), None);
        // Replace, which may leave the name in another case: still the file that was there.
        std::fs::remove_file(p(&fx.0, "dst\\x.txt")).unwrap();
        std::fs::copy(&src, p(&fx.0, "dst\\X.TXT")).unwrap();
        assert_eq!(landed_now(&plan[0], &[]), None);
        std::fs::remove_file(p(&fx.0, "dst\\X.TXT")).unwrap();
        std::fs::write(p(&fx.0, "dst\\x.txt"), "theirs").unwrap();
        // A new file of a fitting name with other content is somebody else's.
        std::fs::write(p(&fx.0, "dst\\x (2).txt"), "not hello").unwrap();
        assert_eq!(landed_now(&plan[0], &[]), None);
        // Two new copies: which one is ours cannot be told.
        std::fs::copy(&src, p(&fx.0, "dst\\x (3).txt")).unwrap();
        std::fs::copy(&src, p(&fx.0, "dst\\x (4).txt")).unwrap();
        assert_eq!(landed_now(&plan[0], &[]), None);
        // One of them claimed by another source of the same transfer leaves the other.
        assert_eq!(
            landed_now(&plan[0], &[p(&fx.0, "dst\\x (3).txt")]),
            Some(p(&fx.0, "dst\\x (4).txt"))
        );
    }

    #[test]
    fn landed_finds_a_moved_source_by_what_it_held() {
        let (fx, src, dst) = transfer_fixture("landedmove");
        std::fs::write(p(&fx.0, "dst\\x.txt"), "theirs").unwrap();
        let plan = plan_transfer(std::slice::from_ref(&src), &dst);
        std::fs::rename(&src, p(&fx.0, "dst\\x (2).txt")).unwrap();
        assert_eq!(landed_now(&plan[0], &[]), Some(p(&fx.0, "dst\\x (2).txt")));
        // A folder lands under its own name.
        std::fs::create_dir_all(fx.0.join("src\\sub")).unwrap();
        let plan = plan_transfer(&[p(&fx.0, "src\\sub")], &dst);
        std::fs::rename(fx.0.join("src\\sub"), fx.0.join("dst\\sub")).unwrap();
        assert_eq!(landed_now(&plan[0], &[]), Some(p(&fx.0, "dst\\sub")));
    }

    #[test]
    fn a_folder_counts_only_when_it_is_the_source_or_a_copy_of_it() {
        let (fx, _, dst) = transfer_fixture("folders");
        std::fs::create_dir_all(fx.0.join("src\\Photos")).unwrap();
        std::fs::write(fx.0.join("src\\Photos\\a.jpg"), "a").unwrap();
        let photos = p(&fx.0, "src\\Photos");
        // Copy shape: the source stays. Another program later makes a folder of a fitting name: not ours.
        let plan = plan_transfer(std::slice::from_ref(&photos), &dst);
        std::fs::create_dir_all(fx.0.join("dst\\Photos - Old")).unwrap();
        std::fs::write(fx.0.join("dst\\Photos - Old\\mine.doc"), "x").unwrap();
        assert_eq!(landed_now(&plan[0], &[]), None);
        // A copy made since the plan holds the same names: ours.
        std::fs::create_dir_all(fx.0.join("dst\\Photos")).unwrap();
        std::fs::write(fx.0.join("dst\\Photos\\A.JPG"), "a").unwrap();
        assert_eq!(landed_now(&plan[0], &[]), Some(p(&fx.0, "dst\\Photos")));
        std::fs::remove_dir_all(fx.0.join("dst\\Photos")).unwrap();
        // Move shape: the source went elsewhere, and the fitting folder is still someone else's.
        let plan = plan_transfer(std::slice::from_ref(&photos), &dst);
        std::fs::rename(&photos, fx.0.join("elsewhere")).unwrap();
        std::fs::create_dir_all(fx.0.join("dst\\Photos (2)")).unwrap();
        assert_eq!(landed_now(&plan[0], &[]), None);
        // Moved in within the volume: the item itself, whatever it holds now.
        std::fs::rename(fx.0.join("elsewhere"), fx.0.join("dst\\Photos")).unwrap();
        std::fs::write(fx.0.join("dst\\Photos\\new.txt"), "n").unwrap();
        assert_eq!(landed_now(&plan[0], &[]), Some(p(&fx.0, "dst\\Photos")));
    }

    #[test]
    fn id_of_tells_a_re_made_file_apart() {
        let fx = fixture("id");
        let f = p(&fx.0, "a.txt");
        std::fs::write(&f, "a").unwrap();
        let id = id_of(&f).unwrap();
        std::fs::write(&f, "edited").unwrap();
        std::fs::rename(&f, p(&fx.0, "b.txt")).unwrap();
        assert_eq!(
            id_of(&p(&fx.0, "b.txt")),
            Some(id),
            "an edit and a rename keep the item"
        );
        std::fs::write(&f, "a").unwrap();
        assert_ne!(id_of(&f), Some(id));
        assert_eq!(id_of(&p(&fx.0, "missing.txt")), None);
        assert!(id_of(&fx.0.to_string_lossy()).is_some(), "folders too");
    }

    #[test]
    fn undo_refuses_an_item_it_did_not_make_or_move() {
        // Each refusal happens before any shell call.
        let fx = fixture("proof");
        let (a, b) = (p(&fx.0, "a.txt"), p(&fx.0, "b.txt"));
        std::fs::write(&a, "made").unwrap();
        let made = Op::created(vec![a.clone()]);
        std::fs::write(&b, "moved").unwrap();
        let moved = Op::moved(vec![(p(&fx.0, "c.txt"), b.clone())]);
        let renamed = Op::rename(p(&fx.0, "d.txt"), b.clone()).unwrap();
        // Both replaced by other items under the same names.
        std::fs::remove_file(&a).unwrap();
        std::fs::remove_file(&b).unwrap();
        std::fs::write(&a, "theirs").unwrap();
        std::fs::write(&b, "theirs").unwrap();
        for op in [made, moved, renamed] {
            assert_eq!(
                reverse_both(HWND::default(), vec![op.clone()], true),
                Reversed::default(),
                "{op:?}: nothing done, nothing left"
            );
        }
        assert_eq!(std::fs::read_to_string(&a).unwrap(), "theirs");
        assert_eq!(std::fs::read_to_string(&b).unwrap(), "theirs");
        assert!(!Path::new(&p(&fx.0, "c.txt")).exists() && !Path::new(&p(&fx.0, "d.txt")).exists());
    }

    #[test]
    fn undo_of_a_skipped_transfer_does_nothing() {
        let (fx, src, dst) = transfer_fixture("skipped");
        std::fs::write(p(&fx.0, "dst\\x.txt"), "theirs").unwrap();
        let plan = plan_transfer(std::slice::from_ref(&src), &dst);
        assert!(reverse_with(HWND::default(), vec![Op::Transfer(plan)], true).is_empty());
        assert_eq!(
            std::fs::read_to_string(p(&fx.0, "dst\\x.txt")).unwrap(),
            "theirs"
        );
        assert!(Path::new(&src).exists());
    }

    /// A Created entry for the log tests, which never touch the disk.
    fn made(p: &str) -> Op {
        Op::Created(vec![(s(p), (1, [1; 16]))])
    }

    #[test]
    fn log_ignores_a_record_while_busy() {
        let mut l = Log::default();
        l.record(made("C:\\a"));
        assert!(l.take(false).is_some());
        l.record(made("C:\\b"));
        l.put(false, vec![Op::Recycled(vec![(s("C:\\a"), s("bin"))])]);
        assert!(l.take(false).is_none());
        assert!(l.take(true).is_some());
    }

    #[test]
    fn log_moves_entries_between_stacks() {
        let mut l = Log::default();
        let r1 = Op::Rename {
            from: s("C:\\a\\1"),
            to: s("C:\\a\\2"),
            id: (1, [2; 16]),
        };
        let c = made("C:\\a\\n");
        let rec = Op::Recycled(vec![(s("C:\\a\\n"), s("bin"))]);
        l.record(r1);
        l.record(c.clone());
        assert_eq!(l.take(false), Some(vec![c]));
        l.put(false, vec![rec.clone()]);
        assert_eq!(l.take(true), Some(vec![rec]));
        let back = vec![made("C:\\a\\n")];
        l.put(true, back.clone());
        assert_eq!(l.take(false), Some(back));
        l.put(false, vec![]);
        assert_eq!(l.take(true), None);
        l.record(made("C:\\a\\m"));
        assert_eq!(l.take(true), None);
    }

    #[test]
    fn home_hide_reverses_by_flipping_and_redoes() {
        let mut l = Log::default();
        l.record(Op::Home {
            keys: vec![],
            hid: true,
        });
        assert_eq!(l.take(false), None, "nothing hidden is no entry");
        let hid = Op::Home {
            keys: vec![s("C7827.mp4")],
            hid: true,
        };
        l.record(hid.clone());
        let r = reverse_all(HWND::default(), l.take(false).unwrap());
        assert_eq!(
            r,
            Reversed {
                done: vec![Op::Home {
                    keys: vec![s("C7827.mp4")],
                    hid: false
                }],
                left: vec![]
            }
        );
        l.finish(false, r);
        let again = reverse_all(HWND::default(), l.take(true).unwrap());
        assert_eq!(again.done, [hid], "redo hides it again");
    }

    #[test]
    fn log_ignores_virtual_empty_and_trims_oldest() {
        let mut l = Log::default();
        l.record(Op::Created(vec![]));
        l.record(Op::Transfer(vec![]));
        l.record(Op::Rename {
            from: s("::{x}\\a"),
            to: s("::{x}\\b"),
            id: (1, [1; 16]),
        });
        l.record(Op::Rename {
            from: s("C:\\a"),
            to: s("C:\\a"),
            id: (1, [1; 16]),
        });
        assert_eq!(l.take(false), None);
        for i in 0..40 {
            l.record(made(&format!("C:\\a\\{i}")));
        }
        assert_eq!(l.take(false), Some(vec![made("C:\\a\\39")]));
        l.put(false, vec![]);
        assert_eq!(l.undo.len(), 31);
    }

    #[test]
    fn log_take_refuses_while_busy() {
        let mut l = Log::default();
        l.record(made("C:\\a"));
        l.record(made("C:\\b"));
        assert!(l.take(false).is_some());
        assert!(l.take(false).is_none());
        l.put(false, vec![]);
        assert!(l.take(false).is_some());
    }

    #[test]
    fn long_paths_are_too_long_to_recycle() {
        assert!(!too_long_to_recycle(r"C:\a\b.txt"));
        assert!(
            !too_long_to_recycle(&format!(r"C:\{}", "a".repeat(256))),
            "259 units"
        );
        assert!(too_long_to_recycle(&format!(r"C:\{}", "a".repeat(257))));
    }

    #[test]
    fn recycle_flags_follow_the_confirmation_setting() {
        let has = |f: FILEOPERATION_FLAGS, x: FILEOPERATION_FLAGS| f.0 & x.0 == x.0;
        let (on, off) = (recycle_flags(true), recycle_flags(false));
        assert!(
            !has(on, FOF_NOCONFIRMATION)
                && has(on, FOF_WANTNUKEWARNING)
                && has(on, FOF_ALLOWUNDO)
                && has(on, FOFX_SHOWELEVATIONPROMPT)
        );
        assert!(has(off, FOF_NOCONFIRMATION) && has(off, FOF_WANTNUKEWARNING));
    }

    #[test]
    fn copy_into_reports_where_each_file_landed() {
        let _l = SHELL.lock();
        let _c = ComInit::sta();
        let fx = fixture("copy-into");
        for d in ["src\\sub", "dst"] {
            std::fs::create_dir_all(fx.0.join(d)).unwrap();
        }
        for (n, t) in [("src\\x.txt", "x"), ("src\\sub\\a.txt", "a")] {
            std::fs::write(fx.0.join(n), t).unwrap();
        }
        let (x, sub, src, dst) = (
            p(&fx.0, "src\\x.txt"),
            p(&fx.0, "src\\sub"),
            p(&fx.0, "src"),
            p(&fx.0, "dst"),
        );
        // A folder's files are reported one by one, each under its real path.
        let got = copy_into(HWND::default(), &[x.clone(), sub.clone()], &dst, true);
        let want = [
            (x.clone(), p(&fx.0, "dst\\x.txt")),
            (sub.clone(), p(&fx.0, "dst\\sub")),
            (p(&fx.0, "src\\sub\\a.txt"), p(&fx.0, "dst\\sub\\a.txt")),
        ];
        assert_eq!(
            got.iter()
                .map(|(f, t, hr)| (f.clone(), t.clone().unwrap_or_default(), hr.is_ok()))
                .collect::<Vec<_>>(),
            want.map(|(f, t)| (f, t, true))
        );
        // Into its own folder: a copy under another name (the shell's localized "x - Copy.txt"), reported as such.
        let same = copy_into(HWND::default(), std::slice::from_ref(&x), &src, true);
        let [(from, Some(to), hr)] = &same[..] else {
            panic!("{same:?}")
        };
        assert!(
            from == &x
                && to != &x
                && hr.is_ok()
                && Path::new(to).parent() == Path::new(&x).parent(),
            "{same:?}"
        );
        assert_eq!(std::fs::read_to_string(to).unwrap(), "x");
        // Nothing to copy: nothing reported.
        assert!(copy_into(HWND::default(), &[p(&fx.0, "gone.txt")], &dst, true).is_empty());
    }

    #[test]
    fn rename_reverses_and_returns_its_inverse() {
        let _l = SHELL.lock();
        let _c = ComInit::sta();
        let fx = fixture("rename");
        std::fs::write(fx.0.join("b.txt"), b"x").unwrap();
        let (a, b) = (p(&fx.0, "a.txt"), p(&fx.0, "b.txt"));
        let r = reverse_with(
            HWND::default(),
            vec![Op::rename(a.clone(), b.clone()).unwrap()],
            true,
        );
        assert!(Path::new(&a).exists() && !Path::new(&b).exists());
        assert_eq!(r, vec![Op::rename(b.clone(), a.clone()).unwrap()]);
        reverse_with(HWND::default(), r, true);
        assert!(Path::new(&b).exists() && !Path::new(&a).exists());
    }

    fn item_at(path: &str, folder: bool) -> (String, bool) {
        (s(path), folder)
    }

    #[test]
    fn rename_names_number_and_keep_extensions() {
        let items = [
            item_at("C:\\d\\c.jpg", false),
            item_at("C:\\d\\a.txt", false),
            item_at("C:\\d\\e.tar.gz", false),
            item_at("C:\\d\\noext", false),
            item_at("C:\\d\\folder.v2", true),
        ];
        let names = rename_names(&items, "new", |_| HashSet::new());
        assert_eq!(
            names,
            ["new (1).jpg", "new (2).txt", "new (3).gz", "new (4)", "new (5)"]
        );
    }

    #[test]
    fn rename_names_skip_taken() {
        let a = item_at("C:\\d\\a.txt", false);
        let b = item_at("C:\\d\\b.txt", false);
        // A name taken by a file that is not selected is skipped.
        assert_eq!(
            rename_names(&[a.clone(), b.clone()], "new", |_| HashSet::from([s(
                "new (2).txt"
            )])),
            ["new (1).txt", "new (3).txt"]
        );
        // An item already called that keeps its own name when its number comes up; a different case is no other name.
        let own = item_at("C:\\d\\NEW (1).TXT", false);
        assert_eq!(
            rename_names(&[own, b.clone()], "new", |_| HashSet::from([s(
                "new (1).txt"
            )])),
            ["new (1).TXT", "new (2).txt"]
        );
        // Another item's name is taken for this one.
        assert_eq!(
            rename_names(&[a, b], "new", |_| HashSet::from([s("new (1).txt")])),
            ["new (2).txt", "new (3).txt"]
        );
        // Each folder is read once, and its names are its own.
        let items = [item_at("C:\\d\\a.txt", false), item_at("C:\\e\\a.txt", false)];
        let reads = RefCell::new(Vec::new());
        let names = rename_names(&items, "n", |d| {
            reads.borrow_mut().push(s(d));
            if d == "C:\\d" {
                HashSet::from([s("n (1).txt")])
            } else {
                HashSet::new()
            }
        });
        assert_eq!(names, ["n (2).txt", "n (3).txt"]);
        assert_eq!(reads.into_inner(), ["C:\\d", "C:\\e"]);
    }

    #[test]
    fn rename_all_never_replaces_and_undoes_as_one() {
        let _l = SHELL.lock();
        let _c = ComInit::sta();
        let (_fx, d) = long_fixture("renameall");
        let originals = ["a.txt", "b.txt", "c.txt", "d.txt"];
        for n in originals {
            std::fs::write(d.join(n), n).unwrap();
        }
        let paths: Vec<String> = originals.iter().map(|n| p(&d, n)).collect();
        let dir = d.to_string_lossy().into_owned();
        let items: Vec<(String, bool)> = paths.iter().map(|p| (p.clone(), false)).collect();
        let names = rename_names(&items, "new", |_| {
            names_lower(&dir).into_iter().map(|(_, l)| l).collect()
        });
        assert_eq!(
            names,
            ["new (1).txt", "new (2).txt", "new (3).txt", "new (4).txt"]
        );
        // Something takes the second name after the plan was made.
        let taken = p(&d, "new (2).txt");
        let t = taken.clone();
        BEFORE_PERFORM.with(|b| {
            *b.borrow_mut() = Some(Box::new(move || std::fs::write(&t, "colliding").unwrap()))
        });
        let plan: Vec<(String, String)> = paths.iter().cloned().zip(names).collect();
        let done = rename_all(HWND::default(), &plan, true);
        assert_eq!(done.len(), 4, "{done:?}");
        let contents = |dir: &Path| -> Vec<String> {
            let mut v: Vec<String> = std::fs::read_dir(dir)
                .unwrap()
                .map(|e| std::fs::read_to_string(e.unwrap().path()).unwrap())
                .collect();
            v.sort();
            v
        };
        assert_eq!(
            contents(&d),
            ["a.txt", "b.txt", "c.txt", "colliding", "d.txt"]
        );
        assert_eq!(std::fs::read_to_string(&taken).unwrap(), "colliding");
        // One entry, one undo, one redo.
        let mut log = Log::default();
        log.record_all(done.iter().filter_map(|(f, t)| Op::rename(f.clone(), t.clone())).collect());
        assert_eq!(log.undo.len(), 1);
        let back = reverse_with(HWND::default(), log.take(false).unwrap(), true);
        log.put(false, back);
        for n in originals {
            assert_eq!(std::fs::read_to_string(d.join(n)).unwrap(), n);
        }
        assert_eq!(std::fs::read_to_string(&taken).unwrap(), "colliding");
        let again = reverse_with(HWND::default(), log.take(true).unwrap(), true);
        log.put(true, again);
        for (_, to) in &done {
            assert!(Path::new(to).exists(), "{to}");
        }
        assert!(!d.join("a.txt").exists());
    }

    #[test]
    fn rename_all_refuses_anything_but_a_file_name() {
        let _l = SHELL.lock();
        let _c = ComInit::sta();
        let (_fx, d) = long_fixture("renamebad");
        let w = d.join("w");
        std::fs::create_dir_all(w.join("sub")).unwrap();
        let originals = ["a.txt", "b.txt", "c.txt", "d.txt"];
        for n in originals {
            std::fs::write(w.join(n), n).unwrap();
        }
        let names = |dir: &Path| -> Vec<String> {
            let mut v: Vec<String> = std::fs::read_dir(dir)
                .unwrap()
                .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
                .collect();
            v.sort();
            v
        };
        let root_x = Path::new(r"C:\x").exists();
        for bad in [r"..\x (1).txt", r"sub\y (1).txt", "a/b", "a:b", r"C:\x", "", ".", ".."] {
            let plan: Vec<(String, String)> = originals
                .iter()
                .enumerate()
                .map(|(i, n)| {
                    (
                        p(&w, n),
                        if i == 1 {
                            s(bad)
                        } else {
                            format!("new ({}).txt", i + 1)
                        },
                    )
                })
                .collect();
            assert_eq!(rename_all(HWND::default(), &plan, true), [], "{bad:?}");
            for n in originals {
                assert_eq!(std::fs::read_to_string(w.join(n)).unwrap(), n, "{bad:?}");
            }
            assert_eq!(
                names(&w),
                ["a.txt", "b.txt", "c.txt", "d.txt", "sub"],
                "{bad:?}"
            );
            assert_eq!(names(&w.join("sub")), Vec::<String>::new(), "{bad:?}");
            assert_eq!(names(&d), ["w"], "{bad:?}");
            assert_eq!(Path::new(r"C:\x").exists(), root_x, "{bad:?}");
        }
    }

    #[test]
    fn rename_all_changes_only_the_case() {
        let _l = SHELL.lock();
        let _c = ComInit::sta();
        let (_fx, d) = long_fixture("renamecase");
        std::fs::write(d.join("NEW (1).TXT"), "x").unwrap();
        let from = p(&d, "NEW (1).TXT");
        let done = rename_all(HWND::default(), &[(from.clone(), s("new (1).TXT"))], true);
        let names: Vec<String> = std::fs::read_dir(&d)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, ["new (1).TXT"], "{done:?}");
    }

    /// What `d` holds, sorted: each folder as `path\`, each file as `path=content`, paths relative to `d`.
    fn tree(d: &Path) -> Vec<String> {
        let (mut v, mut dirs) = (Vec::new(), vec![d.to_path_buf()]);
        while let Some(dir) = dirs.pop() {
            for e in std::fs::read_dir(&dir).unwrap() {
                let path = e.unwrap().path();
                let rel = path.strip_prefix(d).unwrap().to_string_lossy().into_owned();
                if path.is_dir() {
                    v.push(format!("{rel}\\"));
                    dirs.push(path);
                } else {
                    v.push(format!("{rel}={}", std::fs::read_to_string(&path).unwrap()));
                }
            }
        }
        v.sort();
        v
    }

    /// The newest entry of `log` reversed and finished, as Ctrl+Z (or Ctrl+Y) does.
    fn ctrl_z(log: &mut Log, redo: bool) -> Reversed {
        let r = reverse_both(HWND::default(), log.take(redo).unwrap(), true);
        let copy = Reversed {
            done: r.done.clone(),
            left: r.left.clone(),
        };
        log.finish(redo, r);
        copy
    }

    #[test]
    fn a_folder_and_its_file_renamed_together_undo_and_redo_as_one() {
        let _l = SHELL.lock();
        let _c = ComInit::sta();
        for (k, folder_first) in [true, false].into_iter().enumerate() {
            let (_fx, d) = long_fixture(&format!("nested{k}"));
            std::fs::create_dir_all(d.join("n1")).unwrap();
            std::fs::write(d.join("n1\\n1x.txt"), "n1x.txt").unwrap();
            std::fs::write(d.join("n1y.txt"), "n1y.txt").unwrap();
            let base = tree(&d);
            let mut items = vec![
                item_at(&p(&d, "n1"), true),
                item_at(&p(&d, "n1y.txt"), false),
                item_at(&p(&d, "n1\\n1x.txt"), false),
            ];
            if !folder_first {
                items.reverse();
            }
            let names = rename_names(&items, "p", |dir| {
                names_lower(dir).into_iter().map(|(_, l)| l).collect()
            });
            let plan: Vec<(String, String)> =
                items.iter().map(|(p, _)| p.clone()).zip(names).collect();
            let r = rename_batch(HWND::default(), &plan, true);
            let renamed = tree(&d);
            let want = if folder_first {
                ["p (1)\\", "p (1)\\p (3).txt=n1x.txt", "p (2).txt=n1y.txt"]
            } else {
                ["p (2).txt=n1y.txt", "p (3)\\", "p (3)\\p (1).txt=n1x.txt"]
            };
            assert_eq!(renamed, want, "folder first: {folder_first}, {r:?}");
            assert!(r.why.is_none() && r.ops.len() == 3, "{r:?}");
            // Each row's new path is where its item is now, the child's under its folder's new name.
            assert!(r.done.iter().all(|(_, to)| Path::new(to).exists()), "{r:?}");
            let mut log = Log::default();
            log.record_all(r.ops);
            let undo = ctrl_z(&mut log, false);
            assert_eq!(
                tree(&d),
                base,
                "one undo, folder first: {folder_first}, {undo:?}"
            );
            assert!(undo.left.is_empty() && undo.done.len() == 3, "{undo:?}");
            let redo = ctrl_z(&mut log, true);
            assert_eq!(tree(&d), renamed, "redo: {redo:?}");
            let again = ctrl_z(&mut log, false);
            assert_eq!(tree(&d), base, "undo again: {again:?}");
        }
    }

    #[test]
    fn undo_of_many_renames_leaves_a_taken_name_and_a_swapped_item() {
        let _l = SHELL.lock();
        let _c = ComInit::sta();
        let (_fx, d) = long_fixture("many");
        let names: Vec<String> = (0..40).map(|i| format!("f{i:02}.txt")).collect();
        for n in &names {
            std::fs::write(d.join(n), n).unwrap();
        }
        let items: Vec<(String, bool)> = names.iter().map(|n| item_at(&p(&d, n), false)).collect();
        let plan: Vec<(String, String)> = items
            .iter()
            .map(|(p, _)| p.clone())
            .zip(rename_names(&items, "r", |_| HashSet::new()))
            .collect();
        let r = rename_batch(HWND::default(), &plan, true);
        assert_eq!(r.ops.len(), 40, "{:?}", r.why);
        let renamed = tree(&d);
        // Meanwhile another file takes f05.txt's old name, and f12.txt (now "r (13).txt") is replaced by another file.
        std::fs::write(d.join("f05.txt"), "theirs").unwrap();
        let swapped = d.join("r (13).txt");
        std::fs::remove_file(&swapped).unwrap();
        std::fs::write(&swapped, "swapped").unwrap();
        let mut log = Log::default();
        log.record_all(r.ops);
        let undo = ctrl_z(&mut log, false);
        assert!(undo.done.len() == 38 && undo.left.is_empty(), "{undo:?}");
        let mut want: Vec<String> = names
            .iter()
            .filter(|n| !["f05.txt", "f12.txt"].contains(&n.as_str()))
            .map(|n| format!("{n}={n}"))
            .collect();
        want.extend([s("f05.txt=theirs"), s("r (6).txt=f05.txt"), s("r (13).txt=swapped")]);
        want.sort();
        assert_eq!(tree(&d), want);
        // Redo renames the 38 again; the two that stayed are not touched.
        let redo = ctrl_z(&mut log, true);
        assert_eq!(redo.done.len(), 38, "{redo:?}");
        let mut want: Vec<String> =
            renamed.iter().filter(|l| !l.starts_with("r (13).txt=")).cloned().collect();
        want.extend([s("f05.txt=theirs"), s("r (13).txt=swapped")]);
        want.sort();
        assert_eq!(tree(&d), want);
    }

    #[test]
    fn a_batch_undo_never_renames_an_item_swapped_while_the_shell_runs() {
        let _l = SHELL.lock();
        let _c = ComInit::sta();
        let (_fx, d) = long_fixture("batchswap");
        let names: Vec<String> = (0..6).map(|i| format!("f{i}.txt")).collect();
        for n in &names {
            std::fs::write(d.join(n), n).unwrap();
        }
        let plan: Vec<(String, String)> = names
            .iter()
            .enumerate()
            .map(|(i, n)| (p(&d, n), format!("r ({}).txt", i + 1)))
            .collect();
        let mut log = Log::default();
        log.record_all(rename_batch(HWND::default(), &plan, true).ops);
        swap_before_perform(&p(&d, "r (4).txt"));
        let undo = ctrl_z(&mut log, false);
        // The shell cancels what follows a refused item in the same operation: that waits for the next Ctrl+Z.
        assert_eq!(undo.done.len() + undo.left.len(), 5, "{undo:?}");
        if !undo.left.is_empty() {
            let again = ctrl_z(&mut log, false);
            assert!(
                again.done.len() == undo.left.len() && again.left.is_empty(),
                "{again:?}"
            );
        }
        let mut want: Vec<String> =
            names.iter().filter(|n| *n != "f3.txt").map(|n| format!("{n}={n}")).collect();
        want.push(s("r (4).txt=theirs"));
        assert_eq!(tree(&d), want);
    }

    #[test]
    fn rename_steps_swaps_cycles_and_chains_and_one_undo_puts_all_back() {
        let _l = SHELL.lock();
        let _c = ComInit::sta();
        let (_fx, d) = long_fixture("steps");
        for n in ["a.txt", "b.txt", "c.txt", "x.txt", "y.txt", "m.txt", "n.txt"] {
            std::fs::write(d.join(n), n).unwrap();
        }
        let base = tree(&d);
        // A cycle of three, a swap, a chain to a free name, a change of case only.
        let plan: Vec<(String, String)> = [
            ("a.txt", "b.txt"),
            ("b.txt", "c.txt"),
            ("c.txt", "a.txt"),
            ("x.txt", "y.txt"),
            ("y.txt", "x.txt"),
            ("m.txt", "n.txt"),
            ("n.txt", "Z.txt"),
        ]
        .iter()
        .map(|(f, t)| (p(&d, f), s(t)))
        .collect();
        let r = rename_steps(HWND::default(), &plan, true);
        let renamed = tree(&d);
        assert_eq!(
            renamed,
            [
                "Z.txt=n.txt",
                "a.txt=c.txt",
                "b.txt=a.txt",
                "c.txt=b.txt",
                "n.txt=m.txt",
                "x.txt=y.txt",
                "y.txt=x.txt"
            ],
            "{r:?}"
        );
        assert!(r.why.is_none() && r.done.len() == 7, "{r:?}");
        // Each row names where its item is now, under its own new name.
        for ((from, name), (f, at)) in plan.iter().zip(&r.done) {
            assert!(
                from.eq_ignore_ascii_case(f) && at.ends_with(&format!("\\{name}")),
                "{f} -> {at}"
            );
        }
        let mut log = Log::default();
        log.record_all(r.ops);
        let undo = ctrl_z(&mut log, false);
        assert_eq!(tree(&d), base, "one undo: {undo:?}");
        assert!(undo.left.is_empty(), "{undo:?}");
        let redo = ctrl_z(&mut log, true);
        assert_eq!(tree(&d), renamed, "redo: {redo:?}");
        let again = ctrl_z(&mut log, false);
        assert_eq!(tree(&d), base, "undo again: {again:?}");
        // No temporary name is left behind.
        assert!(
            std::fs::read_dir(&d).unwrap().all(|e| !e
                .unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with("~rexplorer"))
        );
    }

    #[test]
    fn rename_steps_stopped_halfway_leaves_temporary_names_that_one_undo_puts_back() {
        use std::os::windows::fs::OpenOptionsExt;
        let _l = SHELL.lock();
        let _c = ComInit::sta();
        let (_fx, d) = long_fixture("stepsfail");
        for n in ["a.txt", "b.txt", "c.txt"] {
            std::fs::write(d.join(n), n).unwrap();
        }
        let base = tree(&d);
        // A cycle whose last file is held open without sharing: the shell cannot rename it.
        let held = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(d.join("c.txt"))
            .unwrap();
        let plan: Vec<(String, String)> =
            [("a.txt", "b.txt"), ("b.txt", "c.txt"), ("c.txt", "a.txt")]
                .iter()
                .map(|(f, t)| (p(&d, f), s(t)))
                .collect();
        let r = rename_steps(HWND::default(), &plan, true);
        drop(held);
        assert!(r.done.len() < 3, "{r:?}");
        assert!(
            r.done.iter().all(|(_, at)| at.contains(crate::rename::TEMP_PREFIX)),
            "the second step did not run: {r:?}"
        );
        let mut log = Log::default();
        log.record_all(r.ops);
        let undo = ctrl_z(&mut log, false);
        assert_eq!(tree(&d), base, "{undo:?}");
    }

    #[test]
    fn rename_batch_says_why_a_name_is_too_long_and_renames_in_a_deep_folder() {
        use windows::Win32::Foundation::E_FAIL;
        let _l = SHELL.lock();
        let _c = ComInit::sta();
        let (_fx, d) = long_fixture("toolong");
        for n in ["a.txt", "b.txt"] {
            std::fs::write(d.join(n), n).unwrap();
        }
        let long = "n".repeat(250);
        let plan = [
            (p(&d, "a.txt"), format!("{long} (1).txt")),
            (p(&d, "b.txt"), format!("{long} (2).txt")),
        ];
        let r = rename_batch(HWND::default(), &plan, true);
        assert_eq!(
            r.why.as_ref().map(|e| e.code()),
            Some(ERROR_FILENAME_EXCED_RANGE.to_hresult()),
            "{r:?}"
        );
        assert!(r.done.is_empty() && r.ops.is_empty(), "{r:?}");
        let r = rename_batch(
            HWND::default(),
            &[(p(&d, "a.txt"), s("con.x (1).txt")), (p(&d, "b.txt"), s("con.x (2).txt"))],
            true,
        );
        assert_eq!(
            r.why.as_ref().map(|e| e.code()),
            Some(ERROR_INVALID_NAME.to_hresult()),
            "a device name: {r:?}"
        );
        assert_eq!(tree(&d), ["a.txt=a.txt", "b.txt=b.txt"]);
        // A path over MAX_PATH: the shell renames it (reporting short and \\?\ forms), and undo puts back its real
        // name.
        let deep = d.join("x".repeat(100)).join("y".repeat(100));
        std::fs::create_dir_all(&deep).unwrap();
        let (old, new) = (
            deep.join("a long file name.txt"),
            deep.join("renamed (1).txt"),
        );
        std::fs::write(&old, "deep").unwrap();
        let old_s = old.to_string_lossy().into_owned();
        assert!(old_s.len() > 260);
        let r = rename_batch(
            HWND::default(),
            &[(old_s.clone(), s("renamed (1).txt"))],
            true,
        );
        assert!(r.why.is_none(), "{r:?}");
        assert_eq!(r.done, [(old_s, new.to_string_lossy().into_owned())]);
        assert_eq!(std::fs::read_to_string(&new).unwrap(), "deep");
        let back = reverse_with(HWND::default(), r.ops, true);
        assert_eq!(std::fs::read_to_string(&old).unwrap(), "deep", "{back:?}");
        // There too, an item swapped while the shell runs is never renamed.
        let again = reverse_with(HWND::default(), back, true);
        assert!(new.exists(), "{again:?}");
        swap_before_perform(&new.to_string_lossy());
        assert!(reverse_with(HWND::default(), again, true).is_empty());
        assert_eq!(std::fs::read_to_string(&new).unwrap(), "theirs");
        assert!(!old.exists());
        // The user's cancel is no error, nor a failure the shell already showed in its own dialog.
        assert!(why_not(Ok(()), false).is_none());
        assert!(why_not(Err(COPYENGINE_E_USER_CANCELLED.into()), false).is_none());
        assert!(why_not(Err(ERROR_CANCELLED.to_hresult().into()), false).is_none());
        assert!(why_not(Err(E_FAIL.into()), true).is_none());
        assert_eq!(
            why_not(Err(E_FAIL.into()), false).map(|e| e.code()),
            Some(E_FAIL)
        );
    }

    #[test]
    fn moved_back_never_overwrites() {
        let _l = SHELL.lock();
        let _c = ComInit::sta();
        let fx = fixture("moved");
        std::fs::create_dir_all(fx.0.join("src")).unwrap();
        std::fs::create_dir_all(fx.0.join("dst")).unwrap();
        let (sx, dx) = (p(&fx.0, "src\\x.txt"), p(&fx.0, "dst\\x.txt"));
        std::fs::write(&dx, "new").unwrap();
        let r = reverse_with(
            HWND::default(),
            vec![Op::moved(vec![(sx.clone(), dx.clone())])],
            true,
        );
        assert_eq!(std::fs::read_to_string(&sx).unwrap(), "new");
        assert_eq!(r, vec![Op::moved(vec![(dx.clone(), sx.clone())])]);
        std::fs::write(&dx, "other").unwrap();
        let r = reverse_with(HWND::default(), r, true);
        assert!(r.is_empty());
        assert_eq!(std::fs::read_to_string(&sx).unwrap(), "new");
        assert_eq!(std::fs::read_to_string(&dx).unwrap(), "other");
    }

    #[test]
    fn transfer_whose_source_is_gone_moves_back() {
        // A cut and paste that kept both: undo moves the shell's "x (2).txt" back instead of sending it to the bin.
        let _l = SHELL.lock();
        let _c = ComInit::sta();
        let (fx, sx, dst) = transfer_fixture("cutpaste");
        std::fs::write(p(&fx.0, "dst\\x.txt"), "theirs").unwrap();
        let plan = plan_transfer(std::slice::from_ref(&sx), &dst);
        let dx = p(&fx.0, "dst\\x (2).txt");
        std::fs::rename(&sx, &dx).unwrap();
        let r = reverse_with(HWND::default(), vec![Op::Transfer(plan)], true);
        assert_eq!(r, vec![Op::moved(vec![(dx.clone(), sx.clone())])]);
        assert_eq!(std::fs::read_to_string(&sx).unwrap(), "hello");
        assert!(!Path::new(&dx).exists());
        assert_eq!(
            std::fs::read_to_string(p(&fx.0, "dst\\x.txt")).unwrap(),
            "theirs"
        );
    }

    #[test]
    fn a_moved_folder_stays_when_its_old_path_is_made_again() {
        // The user moves logs into the archive (same volume); a program re-makes an empty logs. Undo must not take
        // the archived folder for a copy and recycle it.
        let _l = SHELL.lock();
        let _c = ComInit::sta();
        let (fx, _, dst) = transfer_fixture("remade");
        let logs = p(&fx.0, "src\\logs");
        std::fs::create_dir_all(&logs).unwrap();
        std::fs::write(fx.0.join("src\\logs\\a.log"), "a").unwrap();
        let plan = plan_transfer(std::slice::from_ref(&logs), &dst);
        std::fs::rename(&logs, fx.0.join("dst\\logs")).unwrap();
        std::fs::create_dir_all(&logs).unwrap();
        assert!(reverse_with(HWND::default(), vec![Op::Transfer(plan)], true).is_empty());
        assert_eq!(
            std::fs::read_to_string(fx.0.join("dst\\logs\\a.log")).unwrap(),
            "a"
        );
        // A moved file, its old name taken again by a look-alike.
        let x = p(&fx.0, "src\\x.txt");
        let plan = plan_transfer(std::slice::from_ref(&x), &dst);
        std::fs::rename(&x, fx.0.join("dst\\x.txt")).unwrap();
        std::fs::copy(fx.0.join("dst\\x.txt"), &x).unwrap();
        assert!(reverse_with(HWND::default(), vec![Op::Transfer(plan)], true).is_empty());
        assert_eq!(
            std::fs::read_to_string(fx.0.join("dst\\x.txt")).unwrap(),
            "hello"
        );
    }

    #[test]
    fn a_partial_move_across_volumes_is_not_a_copy() {
        // A move to another volume copies, then deletes the source; a locked file keeps the source folder with only
        // that file. The destination is the only whole copy: undo leaves it.
        let _l = SHELL.lock();
        let _c = ComInit::sta();
        let (fx, _, dst) = transfer_fixture("partial");
        let proj = p(&fx.0, "src\\proj");
        std::fs::create_dir_all(&proj).unwrap();
        std::fs::write(fx.0.join("src\\proj\\a.txt"), "a").unwrap();
        std::fs::write(fx.0.join("src\\proj\\locked.db"), "l").unwrap();
        let plan = plan_transfer(std::slice::from_ref(&proj), &dst);
        std::fs::create_dir_all(fx.0.join("dst\\proj")).unwrap();
        std::fs::write(fx.0.join("dst\\proj\\a.txt"), "a").unwrap();
        std::fs::write(fx.0.join("dst\\proj\\locked.db"), "l").unwrap();
        std::fs::remove_file(fx.0.join("src\\proj\\a.txt")).unwrap();
        assert!(reverse_with(HWND::default(), vec![Op::Transfer(plan)], true).is_empty());
        assert!(
            fx.0.join("dst\\proj\\a.txt").exists() && fx.0.join("dst\\proj\\locked.db").exists()
        );
    }

    #[test]
    fn an_empty_look_alike_folder_is_not_a_copy() {
        let (fx, _, dst) = transfer_fixture("emptyalike");
        let e = p(&fx.0, "src\\empty");
        std::fs::create_dir_all(&e).unwrap();
        let plan = plan_transfer(std::slice::from_ref(&e), &dst);
        std::fs::create_dir_all(fx.0.join("dst\\empty")).unwrap();
        assert_eq!(landed_now(&plan[0], &[]), None);
    }

    #[test]
    fn run_sync_copy_then_undo_removes_copies() {
        let _l = SHELL.lock();
        let _c = ComInit::sta();
        let fx = fixture("sync");
        std::fs::create_dir_all(fx.0.join("src\\sub")).unwrap();
        std::fs::create_dir_all(fx.0.join("dst")).unwrap();
        for n in ["src\\a.txt", "src\\b.txt", "src\\sub\\inner.txt"] {
            std::fs::write(fx.0.join(n), n).unwrap();
        }
        let dst = p(&fx.0, "dst");
        let steps: Vec<Step> = ["a.txt", "b.txt", "sub"]
            .iter()
            .map(|n| Step::Copy {
                from: p(&fx.0, &format!("src\\{n}")),
                into: dst.clone(),
            })
            .collect();
        let (ops, mut report) = run_sync_with(HWND::default(), &steps, None, true, &|| {});
        // Verify copies gets each step's copy as `copy_into` reports it (and the folder's files, which it reads too).
        let copies = std::mem::take(&mut report.copies);
        for n in ["a.txt", "b.txt", "sub"] {
            let (from, to) = (
                p(&fx.0, &format!("src\\{n}")),
                p(&fx.0, &format!("dst\\{n}")),
            );
            assert!(
                copies.iter().any(|c| c.0.eq_ignore_ascii_case(&from)
                    && c.1.as_deref().is_some_and(|t| t.eq_ignore_ascii_case(&to))),
                "{n}: {copies:?}"
            );
        }
        assert_eq!(
            report,
            SyncReport {
                copied: 3,
                ..Default::default()
            }
        );
        // One Created holding every copy, and only the steps' own items (not the file inside the copied folder).
        let [Op::Created(v)] = &ops[..] else {
            panic!("{ops:?}")
        };
        let mut made: Vec<&str> = v.iter().map(|(p, _)| p.as_str()).collect();
        made.sort();
        let want = [p(&fx.0, "dst\\a.txt"), p(&fx.0, "dst\\b.txt"), p(&fx.0, "dst\\sub")];
        assert_eq!(made, want.iter().map(String::as_str).collect::<Vec<_>>());
        let r = reverse_with(HWND::default(), ops, true);
        let _bin = out_of_bin(&r);
        if r.is_empty() && Path::new(&want[0]).exists() {
            println!("skipped: no Recycle Bin");
            return;
        }
        assert!(want.iter().all(|w| !Path::new(w).exists()), "{r:?}");
        assert!(fx.0.join("src\\a.txt").exists() && fx.0.join("src\\sub\\inner.txt").exists());
    }

    static TRIP: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

    /// The number of items a sync's sink lets through before it stops the run itself (0: never).
    pub(super) fn trip_after() -> usize {
        TRIP.load(Ordering::Relaxed)
    }

    thread_local! {
        /// Makes `bin_takes` answer as on a drive without a Recycle Bin.
        static NO_BIN: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    }

    pub(super) fn no_bin() -> bool {
        NO_BIN.get()
    }

    /// On a drive without a Recycle Bin the newer file replaces the old one in place, and Undo, which could only
    /// delete it, does not own it.
    #[test]
    fn run_sync_replaces_in_place_where_the_bin_cannot_take_the_old_file() {
        let _l = SHELL.lock();
        let _c = ComInit::sta();
        let fx = fixture("syncinplace");
        let (src, dst) = replace_fixture(&fx);
        let steps = [
            Step::Replace {
                from: format!("{src}\\new.txt"),
                old: format!("{dst}\\new.txt"),
                into: dst.clone(),
            },
            Step::Copy {
                from: format!("{src}\\plain.txt"),
                into: dst.clone(),
            },
        ];
        NO_BIN.set(true);
        let (ops, report) = run_sync_with(HWND::default(), &steps, None, true, &|| {});
        NO_BIN.set(false);
        let _bin = out_of_bin(&ops);
        assert_eq!(
            (report.copied, report.replaced, report.failed.len()),
            (1, 1, 0),
            "{report:?}"
        );
        assert_eq!(read(&fx, "dst\\new.txt").as_deref(), Some("new"));
        let [Op::Created(c)] = &ops[..] else {
            panic!("{ops:?}")
        };
        assert_eq!(c.len(), 1, "only the plain copy is Undo's: {c:?}");
    }

    /// A Replace fixture: `src\new.txt` ("new", now) replaces `dst\new.txt` ("old", an hour older); `dst\keep.txt`
    /// is only in dst and `src\plain.txt` only in src. Returns (src, dst).
    fn replace_fixture(fx: &Fixture) -> (String, String) {
        std::fs::create_dir_all(fx.0.join("src")).unwrap();
        std::fs::create_dir_all(fx.0.join("dst")).unwrap();
        for (n, t) in [
            ("src\\new.txt", "new"),
            ("src\\plain.txt", "plain"),
            ("dst\\new.txt", "old"),
            ("dst\\keep.txt", "keep"),
        ] {
            std::fs::write(fx.0.join(n), t).unwrap();
        }
        let f = std::fs::File::options().write(true).open(fx.0.join("dst\\new.txt")).unwrap();
        f.set_modified(SystemTime::now() - std::time::Duration::from_secs(3600))
            .unwrap();
        (p(&fx.0, "src"), p(&fx.0, "dst"))
    }

    fn read(fx: &Fixture, n: &str) -> Option<String> {
        std::fs::read_to_string(fx.0.join(n)).ok()
    }

    /// A path may spell a folder by its short 8.3 name (a hosted runner's temp folder is `C:\Users\RUNNER~1\...`): the
    /// engine reports the long spelling, and the sync must still know its copies, count them and leave them to Undo.
    #[test]
    fn run_sync_knows_its_copies_when_a_source_is_spelled_with_a_short_name() {
        use windows::Win32::Storage::FileSystem::GetShortPathNameW;
        let _l = SHELL.lock();
        let _c = ComInit::sta();
        let fx = fixture("sync with a short name");
        let (src, dst) = replace_fixture(&fx);
        let mut buf = vec![0u16; 1024];
        let n = unsafe { GetShortPathNameW(&HSTRING::from(src.as_str()), Some(&mut buf)) } as usize;
        let short = String::from_utf16_lossy(&buf[..n.min(buf.len())]);
        if n == 0 || short.eq_ignore_ascii_case(&src) {
            println!("skipped: this volume keeps no short names");
            return;
        }
        std::fs::write(fx.0.join("src\\gone.txt"), "moved").unwrap();
        let old = format!("{dst}\\new.txt");
        // A copy over a file the bin could not take is not Undo's.
        let undoable = 1 + usize::from(bin_takes(&old));
        let steps = [
            Step::Replace {
                from: format!("{short}\\new.txt"),
                old,
                into: dst.clone(),
            },
            Step::Copy {
                from: format!("{short}\\plain.txt"),
                into: dst.clone(),
            },
            Step::Move {
                from: format!("{short}\\gone.txt"),
                into: dst.clone(),
            },
        ];
        let (ops, report) = run_sync_with(HWND::default(), &steps, None, true, &|| {});
        let _old = out_of_bin(&ops);
        assert_eq!(
            (
                report.copied,
                report.replaced,
                report.moved,
                report.failed.len()
            ),
            (1, 1, 1, 0),
            "{report:?}"
        );
        assert!(
            report.copies.iter().all(|c| c.1.is_some()),
            "every copy is known as made: {report:?}"
        );
        let created: usize =
            ops.iter().map(|o| if let Op::Created(c) = o { c.len() } else { 0 }).sum();
        assert_eq!(created, undoable, "the copies are Undo's: {ops:?}");
    }

    #[test]
    fn run_sync_undo_restores_replaced_file() {
        let _l = SHELL.lock();
        let _c = ComInit::sta();
        let fx = fixture("syncreplace");
        let (src, dst) = replace_fixture(&fx);
        let steps = [
            Step::Replace {
                from: format!("{src}\\new.txt"),
                old: format!("{dst}\\new.txt"),
                into: dst.clone(),
            },
            Step::Copy {
                from: format!("{src}\\plain.txt"),
                into: dst.clone(),
            },
        ];
        let (ops, report) = run_sync_with(HWND::default(), &steps, None, true, &|| {});
        let _old = out_of_bin(&ops);
        if !ops.iter().any(|o| matches!(o, Op::Recycled(_))) {
            println!("skipped: no Recycle Bin ({report:?})");
            return;
        }
        assert_eq!(
            (
                report.copied,
                report.replaced,
                report.failed.len(),
                report.cancelled
            ),
            (1, 1, 0, false),
            "{report:?}"
        );
        assert_eq!(
            (
                read(&fx, "dst\\new.txt").as_deref(),
                read(&fx, "dst\\plain.txt").as_deref()
            ),
            (Some("new"), Some("plain"))
        );
        // Recorded in the order it ran: the old file to the bin, then the copies; an undo walks it newest first.
        let [Op::Recycled(r), Op::Created(c)] = &ops[..] else {
            panic!("{ops:?}")
        };
        assert_eq!((r.len(), c.len()), (1, 2));
        let undone = reverse_with(HWND::default(), ops, true);
        let _copies = out_of_bin(&undone);
        assert_eq!(
            read(&fx, "dst\\new.txt").as_deref(),
            Some("old"),
            "the replaced file's own bytes are back: {undone:?}"
        );
        assert!(
            read(&fx, "dst\\plain.txt").is_none(),
            "the copy went: {undone:?}"
        );
        assert_eq!(
            (
                read(&fx, "dst\\keep.txt").as_deref(),
                read(&fx, "src\\new.txt").as_deref(),
                read(&fx, "src\\plain.txt").as_deref()
            ),
            (Some("keep"), Some("new"), Some("plain"))
        );
    }

    #[test]
    fn run_sync_stop_keeps_partial_undo() {
        static STOP: AtomicBool = AtomicBool::new(false);
        let _l = SHELL.lock();
        let _c = ComInit::sta();
        let fx = fixture("syncstop");
        let (src, dst) = replace_fixture(&fx);
        std::fs::write(fx.0.join("src\\first.txt"), "first").unwrap();
        // Copies run in the order queued: first.txt, then plain.txt and the replacement, which the stop refuses.
        let steps = [
            Step::Copy {
                from: format!("{src}\\first.txt"),
                into: dst.clone(),
            },
            Step::Copy {
                from: format!("{src}\\plain.txt"),
                into: dst.clone(),
            },
            Step::Replace {
                from: format!("{src}\\new.txt"),
                old: format!("{dst}\\new.txt"),
                into: dst.clone(),
            },
        ];
        STOP.store(false, Ordering::Relaxed);
        TRIP.store(1, Ordering::Relaxed);
        let (ops, report) = run_sync_with(HWND::default(), &steps, Some(&STOP), true, &|| {});
        TRIP.store(0, Ordering::Relaxed);
        let _old = out_of_bin(&ops);
        assert!(report.cancelled, "{report:?}");
        assert_eq!(
            (
                read(&fx, "dst\\first.txt").as_deref(),
                read(&fx, "dst\\plain.txt")
            ),
            (Some("first"), None),
            "{report:?}"
        );
        // The old file whose replacement never came is back under its name, so nothing of dst is missing.
        assert_eq!(
            read(&fx, "dst\\new.txt").as_deref(),
            Some("old"),
            "{ops:?} {report:?}"
        );
        // What ran is the entry: the one copy.
        let [Op::Created(c)] = &ops[..] else {
            panic!("{ops:?}")
        };
        assert_eq!(c.len(), 1);
        let undone = reverse_with(HWND::default(), ops, true);
        let _copies = out_of_bin(&undone);
        if undone.is_empty() {
            println!("skipped: no Recycle Bin");
            return;
        }
        let mut left: Vec<String> = std::fs::read_dir(fx.0.join("dst"))
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        left.sort();
        assert_eq!(left, ["keep.txt", "new.txt"], "back to before");
        assert_eq!(read(&fx, "dst\\new.txt").as_deref(), Some("old"));
    }

    // A stopped sync and its undo with a stop set before it ran: nothing is touched.
    #[test]
    fn run_sync_stopped_before_it_starts_touches_nothing() {
        static STOP: AtomicBool = AtomicBool::new(true);
        let _l = SHELL.lock();
        let _c = ComInit::sta();
        let fx = fixture("syncstopfirst");
        let (src, dst) = replace_fixture(&fx);
        let steps = [Step::Replace {
            from: format!("{src}\\new.txt"),
            old: format!("{dst}\\new.txt"),
            into: dst.clone(),
        }];
        let (ops, report) = run_sync_with(HWND::default(), &steps, Some(&STOP), true, &|| {});
        assert!(
            ops.is_empty() && report.cancelled && report.replaced == 0,
            "{ops:?} {report:?}"
        );
        assert_eq!(read(&fx, "dst\\new.txt").as_deref(), Some("old"));
    }

    #[test]
    fn run_sync_reports_a_copy_never_made_for_verify_copies() {
        let _l = SHELL.lock();
        let _c = ComInit::sta();
        let fx = fixture("syncgone");
        std::fs::create_dir_all(fx.0.join("dst")).unwrap();
        let gone = p(&fx.0, "gone.txt");
        let (_, report) = run_sync_with(
            HWND::default(),
            &[Step::Copy {
                from: gone.clone(),
                into: p(&fx.0, "dst"),
            }],
            None,
            true,
            &|| {},
        );
        assert_eq!(report.copies, [(gone, None, E_ABORT)], "{report:?}");
    }

    #[test]
    fn run_sync_move_then_undo_moves_back() {
        let _l = SHELL.lock();
        let _c = ComInit::sta();
        let fx = fixture("syncmove");
        std::fs::create_dir_all(fx.0.join("src\\sub")).unwrap();
        std::fs::create_dir_all(fx.0.join("dst")).unwrap();
        std::fs::write(fx.0.join("src\\a.txt"), "a").unwrap();
        std::fs::write(fx.0.join("src\\sub\\inner.txt"), "i").unwrap();
        let dst = p(&fx.0, "dst");
        let steps: Vec<Step> = ["a.txt", "sub"]
            .iter()
            .map(|n| Step::Move {
                from: p(&fx.0, &format!("src\\{n}")),
                into: dst.clone(),
            })
            .collect();
        let (ops, report) = run_sync_with(HWND::default(), &steps, None, true, &|| {});
        assert_eq!(
            report,
            SyncReport {
                moved: 2,
                ..Default::default()
            }
        );
        // One Moved holding both, and nothing for the file inside the moved folder.
        let [Op::Moved(v)] = &ops[..] else {
            panic!("{ops:?}")
        };
        let mut to: Vec<&str> = v.iter().map(|(_, t, _)| t.as_str()).collect();
        to.sort();
        assert_eq!(to, [p(&fx.0, "dst\\a.txt"), p(&fx.0, "dst\\sub")]);
        assert!(!fx.0.join("src\\a.txt").exists() && fx.0.join("dst\\sub\\inner.txt").exists());
        let r = reverse_with(HWND::default(), ops, true);
        assert!(
            fx.0.join("src\\a.txt").exists() && fx.0.join("src\\sub\\inner.txt").exists(),
            "{r:?}"
        );
        assert!(!fx.0.join("dst\\a.txt").exists() && !fx.0.join("dst\\sub").exists());
    }

    #[test]
    fn transfer_copy_goes_to_the_bin_and_comes_back() {
        let _l = SHELL.lock();
        let _c = ComInit::sta();
        let fx = fixture("transfer");
        std::fs::create_dir_all(fx.0.join("src")).unwrap();
        std::fs::create_dir_all(fx.0.join("dst")).unwrap();
        let n = format!("rexplorer-undo-test-{}.txt", std::process::id());
        let (sx, dx) = (
            p(&fx.0, &format!("src\\{n}")),
            p(&fx.0, &format!("dst\\{n}")),
        );
        std::fs::write(&sx, "x").unwrap();
        let plan = plan_transfer(std::slice::from_ref(&sx), &p(&fx.0, "dst"));
        std::fs::copy(&sx, &dx).unwrap();
        let r = reverse_with(HWND::default(), vec![Op::Transfer(plan)], true);
        let _bin = out_of_bin(&r);
        if r.is_empty() && !Path::new(&dx).exists() {
            println!("skipped: no Recycle Bin");
            return;
        }
        assert!(Path::new(&sx).exists() && !Path::new(&dx).exists());
        let Some(Op::Recycled(v)) = r.first() else {
            panic!("{r:?}")
        };
        assert_eq!(v[0].0, dx);
        // Back with the bin's verb, synchronously: the entry for redo names it at once.
        let record = record_of(&v[0].1).unwrap();
        assert!(record.exists(), "{record:?}");
        let r2 = reverse_with(HWND::default(), r, true);
        assert!(Path::new(&dx).exists());
        assert_eq!(r2, vec![Op::created(vec![dx.clone()])]);
        assert!(matches!(&r2[0], Op::Created(v) if v.len() == 1));
        assert!(!record.exists(), "no $I record is left in the bin");
    }

    #[test]
    fn bin_records_give_their_original_path() {
        let mut v2 = vec![2, 0, 0, 0, 0, 0, 0, 0];
        v2.extend([0; 16]);
        let path: Vec<u16> = "C:\\a\\b.txt\0".encode_utf16().collect();
        v2.extend((path.len() as u32).to_le_bytes());
        v2.extend(path.iter().flat_map(|c| c.to_le_bytes()));
        assert_eq!(record_path(&v2).as_deref(), Some("C:\\a\\b.txt"));
        assert_eq!(record_path(&v2[..v2.len() - 4]), None, "cut short");
        let mut v1 = vec![1, 0, 0, 0, 0, 0, 0, 0];
        v1.extend([0; 16]);
        v1.extend(path.iter().flat_map(|c| c.to_le_bytes()));
        v1.resize(544, 0);
        assert_eq!(record_path(&v1).as_deref(), Some("C:\\a\\b.txt"));
        assert_eq!(record_path(&[3, 0, 0, 0, 0, 0, 0, 0]), None);
        assert_eq!(
            record_of("C:\\$RECYCLE.BIN\\S-1\\$RAB12.txt"),
            Some(std::path::PathBuf::from(
                "C:\\$RECYCLE.BIN\\S-1\\$IAB12.txt"
            ))
        );
        assert_eq!(record_of("C:\\x\\a.txt"), None);
    }

    /// A fixture whose path is the long form (CI's %TEMP% is a short name; the shell reports long ones).
    fn long_fixture(tag: &str) -> (Fixture, std::path::PathBuf) {
        let fx = fixture(tag);
        let long = std::fs::canonicalize(&fx.0)
            .unwrap()
            .to_string_lossy()
            .trim_start_matches(r"\\?\")
            .into();
        (fx, long)
    }

    /// Replaces the file at `p` with another one holding "theirs" just before the shell runs.
    fn swap_before_perform(p: &str) {
        let p = p.to_string();
        BEFORE_PERFORM.with(|b| {
            *b.borrow_mut() = Some(Box::new(move || {
                std::fs::remove_file(&p).unwrap();
                std::fs::write(&p, "theirs").unwrap();
            }))
        });
    }

    #[test]
    fn undo_rename_skips_an_item_swapped_while_the_shell_runs() {
        let _l = SHELL.lock();
        let _c = ComInit::sta();
        let (_fx, d) = long_fixture("swaprename");
        let (a, b) = (p(&d, "a.txt"), p(&d, "b.txt"));
        std::fs::write(&b, "mine").unwrap();
        let op = Op::rename(a.clone(), b.clone()).unwrap();
        swap_before_perform(&b);
        assert!(reverse_with(HWND::default(), vec![op], true).is_empty());
        assert_eq!(std::fs::read_to_string(&b).unwrap(), "theirs");
        assert!(!Path::new(&a).exists());
    }

    #[test]
    fn undo_move_skips_an_item_swapped_while_the_shell_runs() {
        let _l = SHELL.lock();
        let _c = ComInit::sta();
        let (_fx, d) = long_fixture("swapmove");
        std::fs::create_dir_all(d.join("dst")).unwrap();
        let (sx, dx) = (p(&d, "x.txt"), p(&d, "dst\\x.txt"));
        std::fs::write(&dx, "mine").unwrap();
        let op = Op::moved(vec![(sx.clone(), dx.clone())]);
        swap_before_perform(&dx);
        assert!(reverse_with(HWND::default(), vec![op], true).is_empty());
        assert_eq!(std::fs::read_to_string(&dx).unwrap(), "theirs");
        assert!(!Path::new(&sx).exists());
        // The same refusal while another program makes a file at the old path: nothing to redo, or Ctrl+Y would move
        // that file.
        std::fs::write(&dx, "mine").unwrap();
        let op = Op::moved(vec![(sx.clone(), dx.clone())]);
        let (s2, d2) = (sx.clone(), dx.clone());
        BEFORE_PERFORM.with(|b| {
            *b.borrow_mut() = Some(Box::new(move || {
                std::fs::remove_file(&d2).unwrap();
                std::fs::write(&d2, "theirs").unwrap();
                std::fs::write(&s2, "someone else's").unwrap();
            }))
        });
        assert!(reverse_with(HWND::default(), vec![op], true).is_empty());
        assert_eq!(std::fs::read_to_string(&sx).unwrap(), "someone else's");
    }

    #[test]
    fn undo_delete_skips_an_item_swapped_while_the_shell_runs() {
        let _l = SHELL.lock();
        let _c = ComInit::sta();
        let (_fx, d) = long_fixture("swapdelete");
        let n = format!("rexplorer-undo-test-swap-{}.txt", std::process::id());
        let (made, later) = (p(&d, &n), p(&d, &format!("z-{n}")));
        std::fs::write(&made, "mine").unwrap();
        std::fs::write(&later, "mine too").unwrap();
        let op = Op::created(vec![made.clone(), later.clone()]);
        swap_before_perform(&made);
        let r = reverse_with(HWND::default(), vec![op], true);
        assert_eq!(
            std::fs::read_to_string(&made).unwrap(),
            "theirs",
            "the swapped-in file stays"
        );
        // The refusal cancels the items after it in the same operation (the documented behaviour): `later` stays too,
        // and nothing that did not go to the bin is recorded.
        assert!(Path::new(&later).exists());
        assert!(r.is_empty(), "{r:?}");
    }

    #[path = "../../../tests/common/dialogs.rs"]
    mod dialogs;

    /// #84: the re-check with the shell's dialog on screen. A file appears at the old path just before the shell runs,
    /// so the move back would ask Replace or Skip. The engine calls PreMoveItem before that dialog, so a swap made while
    /// it waited went unseen: pressing Replace moved the swapped-in file over the new one (this test, before the sink
    /// also required a free target). Now the sink refuses the move at PreMoveItem, the dialog never shows, and a swap
    /// armed for it never happens: both files stay as they are.
    #[test]
    fn undo_never_reaches_the_conflict_dialog_where_a_swap_would_go_unseen() {
        let _l = SHELL.lock();
        let _c = ComInit::sta();
        let (_fx, d) = long_fixture("swapdialog");
        std::fs::create_dir_all(d.join("dst")).unwrap();
        let (sx, dx) = (p(&d, "x.txt"), p(&d, "dst\\x.txt"));
        std::fs::write(&dx, "mine").unwrap();
        let op = Op::moved(vec![(sx.clone(), dx.clone())]);
        let s2 = sx.clone();
        BEFORE_PERFORM.with(|b| {
            *b.borrow_mut() = Some(Box::new(move || {
                std::fs::write(&s2, "placeholder").unwrap()
            }))
        });
        let d2 = dx.clone();
        let answer = dialogs::answer_conflict_within(40, dialogs::REPLACE, move || {
            std::fs::remove_file(&d2).unwrap();
            std::fs::write(&d2, "theirs").unwrap();
        });
        let r = reverse_both(HWND::default(), vec![op], false);
        let answered = answer.join().unwrap();
        assert!(
            answered.as_ref().is_err_and(|e| e.starts_with("no conflict panel")),
            "{answered:?}"
        );
        assert_eq!(
            std::fs::read_to_string(&dx).ok().as_deref(),
            Some("mine"),
            "not moved: {r:?}"
        );
        assert_eq!(std::fs::read_to_string(&sx).unwrap(), "placeholder");
        assert_eq!(r, Reversed::default());
    }

    #[test]
    fn items_the_shell_cancelled_after_a_swapped_one_stay_undoable() {
        let _l = SHELL.lock();
        let _c = ComInit::sta();
        let (_fx, d) = long_fixture("swapleft");
        let n = format!("rexplorer-undo-test-left-{}.txt", std::process::id());
        let files = [p(&d, &n), p(&d, &format!("y-{n}")), p(&d, &format!("z-{n}"))];
        for f in &files {
            std::fs::write(f, "mine").unwrap();
        }
        let mut log = Log::default();
        log.record(Op::created(files.to_vec()));
        swap_before_perform(&files[0]);
        let entry = log.take(false).unwrap();
        let r = reverse_both(HWND::default(), entry, true);
        assert_eq!(
            std::fs::read_to_string(&files[0]).unwrap(),
            "theirs",
            "the swapped-in file stays"
        );
        assert!(
            Path::new(&files[1]).exists() && Path::new(&files[2]).exists(),
            "the shell cancelled the rest"
        );
        assert!(r.done.is_empty(), "{r:?}");
        assert!(
            matches!(&r.left[..], [Op::Created(v)] if v.iter().map(|(p, _)| p).eq(&files[1..])),
            "{r:?}"
        );
        log.finish(false, r);
        assert!(log.take(true).is_none(), "nothing to redo");
        // The second Ctrl+Z recycles the two that are still ours.
        let again = reverse_both(
            HWND::default(),
            log.take(false).expect("still undoable"),
            true,
        );
        let _bin = out_of_bin(&again.done);
        if again.done.is_empty() && Path::new(&files[1]).exists() {
            println!("skipped: no Recycle Bin");
            return;
        }
        assert!(!Path::new(&files[1]).exists() && !Path::new(&files[2]).exists());
        assert!(again.left.is_empty(), "{again:?}");
        assert!(
            matches!(&again.done[..], [Op::Recycled(v)] if v.len() == 2),
            "{again:?}"
        );
        // Out of the bin again, so the test leaves no bin items behind.
        let back = reverse_with(HWND::default(), again.done, true);
        assert!(
            Path::new(&files[1]).exists() && Path::new(&files[2]).exists(),
            "{back:?}"
        );
    }

    #[test]
    fn recycle_skips_a_path_that_is_gone() {
        let _l = SHELL.lock();
        let _c = ComInit::sta();
        let fx = fixture("gone");
        let n = format!("rexplorer-undo-test-gone-{}.txt", std::process::id());
        let (gone, here) = (p(&fx.0, "gone.txt"), p(&fx.0, &n));
        std::fs::write(&here, "x").unwrap();
        let done = recycle(HWND::default(), &[gone, here.clone()], true);
        let _bin = OutOfBin(done.clone());
        if done.is_empty() && !Path::new(&here).exists() {
            println!("skipped: no Recycle Bin");
            return;
        }
        assert!(
            !Path::new(&here).exists(),
            "the file that exists still goes"
        );
        assert_eq!(
            done.iter().map(|d| d.0.clone()).collect::<Vec<_>>(),
            vec![here.clone()]
        );
        // Out of the user's bin again.
        restore(HWND::default(), &done);
        for _ in 0..50 {
            if Path::new(&here).exists() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        assert!(Path::new(&here).exists());
    }

    /// Where the Recycle Bin cannot take the old file (here a path past MAX_PATH; the same on a drive without a bin)
    /// a Replace never deletes it first: a copy that then fails leaves the old file under its name.
    #[test]
    fn a_replace_whose_copy_fails_never_leaves_the_name_empty() {
        let _l = SHELL.lock();
        let _c = ComInit::sta();
        let (_fx, d) = long_fixture("review-s1");
        let mut dst = d.join("dst");
        while dst.to_string_lossy().encode_utf16().count() < 270 {
            dst = dst.join("d".repeat(40));
        }
        std::fs::create_dir_all(&dst).unwrap();
        std::fs::create_dir_all(d.join("src")).unwrap();
        let (from, old) = (p(&d, "src\\new.txt"), p(&dst, "new.txt"));
        std::fs::write(&from, "new").unwrap();
        std::fs::write(&old, "old").unwrap();
        std::fs::File::options()
            .write(true)
            .open(&old)
            .unwrap()
            .set_modified(SystemTime::now() - std::time::Duration::from_secs(3600))
            .unwrap();
        let steps = [Step::Replace {
            from: from.clone(),
            old: old.clone(),
            into: dst.to_string_lossy().into_owned(),
        }];
        // The source goes away after the old file went and before the copy (a share gone, a stick pulled).
        let (ops, report) = run_sync_with(HWND::default(), &steps, None, true, &|| {
            std::fs::remove_file(&from).unwrap()
        });
        let _bin = out_of_bin(&ops);
        println!("{ops:?} {report:?}");
        assert!(
            Path::new(&old).exists(),
            "the destination lost its file and got none: {ops:?} {report:?}"
        );
    }

    /// The bin's settings decide with the drive: turned off, or smaller than the file, it takes nothing.
    #[test]
    fn the_bin_takes_a_file_only_where_it_is_on_and_large_enough() {
        assert!(
            bin_holds(None, None, u64::MAX),
            "no settings yet: the defaults"
        );
        assert!(bin_holds(Some(0), Some(100), 100 << 20));
        assert!(
            !bin_holds(Some(0), Some(100), (100 << 20) + 1),
            "larger than the bin"
        );
        assert!(
            !bin_holds(Some(1), Some(100), 1),
            "turned off for the drive"
        );
        // This machine's own temp folder: a fixed drive whose bin is on (the sync tests rely on it).
        let fx = fixture("bintakes");
        let (_, dst) = replace_fixture(&fx);
        assert!(bin_takes(&format!("{dst}\\new.txt")));
        assert!(!bin_takes(r"\\server\share\a.txt") && !bin_takes(r"\\?\C:\a.txt"));
        assert!(
            !bin_takes("Q:\\nowhere\\a.txt") || std::path::Path::new("Q:\\").exists(),
            "a drive that is not there"
        );
        // The sync dialog asks for every file to replace, on the window's thread.
        let at = std::time::Instant::now();
        for _ in 0..10_000 {
            assert!(bin_takes(&format!("{dst}\\new.txt")));
        }
        println!(
            "bin_takes: {:?} for 10,000 files of one folder",
            at.elapsed()
        );
        assert!(at.elapsed().as_secs() < 5, "{:?}", at.elapsed());
    }

    /// Review of the fixes, S1: the compare pairs names by the file system's fold (any script), `run_sync_with`
    /// finds its in-place file again by ASCII case only. A pair whose names differ in the case of a letter outside
    /// ASCII must still be left out of what Undo owns, and counted as replaced.
    #[test]
    fn an_in_place_replace_is_not_undos_when_the_names_differ_in_non_ascii_case() {
        let _l = SHELL.lock();
        let _c = ComInit::sta();
        let fx = fixture("review2-case");
        std::fs::create_dir_all(fx.0.join("src")).unwrap();
        std::fs::create_dir_all(fx.0.join("dst")).unwrap();
        let (src, dst) = (p(&fx.0, "src"), p(&fx.0, "dst"));
        let (from, old) = (
            format!("{src}\\\u{c9}t\u{e9}.txt"),
            format!("{dst}\\\u{e9}t\u{e9}.txt"),
        );
        std::fs::write(&from, "new").unwrap();
        std::fs::write(&old, "old").unwrap();
        std::fs::File::options()
            .write(true)
            .open(&old)
            .unwrap()
            .set_modified(SystemTime::now() - std::time::Duration::from_secs(3600))
            .unwrap();
        let steps = [Step::Replace {
            from: from.clone(),
            old: old.clone(),
            into: dst.clone(),
        }];
        NO_BIN.set(true);
        let (ops, report) = run_sync_with(HWND::default(), &steps, None, true, &|| {});
        NO_BIN.set(false);
        let _bin = out_of_bin(&ops);
        println!("{ops:?} {report:?}");
        assert_eq!(
            std::fs::read_to_string(&old).ok().as_deref(),
            Some("new"),
            "replaced in place: {report:?}"
        );
        assert_eq!(
            std::fs::read_dir(&dst).unwrap().count(),
            1,
            "one file under one name"
        );
        assert!(
            ops.is_empty(),
            "Undo owns the newer file, which it could only delete: {ops:?}"
        );
        assert_eq!((report.copied, report.replaced), (0, 1), "{report:?}");
    }

    /// Review of the fixes, S1: the same for the other in-place case, an old file whose path is past MAX_PATH, when
    /// the copy succeeds: Undo must not own the newer file.
    #[test]
    fn an_in_place_replace_past_max_path_is_not_undos() {
        let _l = SHELL.lock();
        let _c = ComInit::sta();
        let (_fx, d) = long_fixture("review2-long");
        let mut dst = d.join("dst");
        while dst.to_string_lossy().encode_utf16().count() < 270 {
            dst = dst.join("d".repeat(40));
        }
        std::fs::create_dir_all(&dst).unwrap();
        std::fs::create_dir_all(d.join("src")).unwrap();
        let (from, old) = (p(&d, "src\\new.txt"), p(&dst, "new.txt"));
        std::fs::write(&from, "new").unwrap();
        std::fs::write(&old, "old").unwrap();
        std::fs::File::options()
            .write(true)
            .open(&old)
            .unwrap()
            .set_modified(SystemTime::now() - std::time::Duration::from_secs(3600))
            .unwrap();
        let steps = [Step::Replace {
            from: from.clone(),
            old: old.clone(),
            into: dst.to_string_lossy().into_owned(),
        }];
        let (ops, report) = run_sync_with(HWND::default(), &steps, None, true, &|| {});
        let _bin = out_of_bin(&ops);
        println!("{ops:?} {report:?}");
        assert_eq!(
            std::fs::read_to_string(&old).ok().as_deref(),
            Some("new"),
            "replaced in place: {report:?}"
        );
        assert!(
            ops.is_empty(),
            "Undo owns the newer file, which it could only delete: {ops:?}"
        );
        assert_eq!((report.copied, report.replaced), (0, 1), "{report:?}");
    }
}

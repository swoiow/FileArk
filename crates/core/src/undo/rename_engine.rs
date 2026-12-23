//! Forward and reverse renames bind the planned object to the handle on which
//! Windows performs FileRenameInformation. A PIDL, path string or a successful path
//! check before IFileOperation is not an identity proof at mutation time.

use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::AsRawHandle;
use std::path::{Component, Path, PathBuf, Prefix};

use windows::Wdk::Storage::FileSystem::{
    FILE_RENAME_INFORMATION,
    FileRenameInformation,
    NtSetInformationFile,
};
use windows::Win32::Foundation::{
    E_FAIL,
    ERROR_ALREADY_EXISTS,
    ERROR_FILE_EXISTS,
    ERROR_FILENAME_EXCED_RANGE,
    ERROR_INVALID_NAME,
    HANDLE,
    HWND,
    RtlNtStatusToDosError,
    WIN32_ERROR,
};
use windows::Win32::Storage::FileSystem::{
    DELETE,
    FILE_FLAG_BACKUP_SEMANTICS,
    FILE_FLAG_OPEN_REPARSE_POINT,
    FILE_ID_INFO,
    FILE_READ_ATTRIBUTES,
    FILE_SHARE_READ,
    FILE_SHARE_WRITE,
    FileIdInfo,
    GetDriveTypeW,
    GetFileInformationByHandleEx,
    GetVolumeInformationByHandleW,
    SYNCHRONIZE,
};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
use windows::Win32::System::IO::IO_STATUS_BLOCK;
use windows::Win32::UI::Shell::{
    CLSID_ProgressDialog,
    IProgressDialog,
    PROGDLG_AUTOTIME,
    PROGDLG_MODAL,
    PROGDLG_NORMAL,
    SHCNE_RENAMEFOLDER,
    SHCNE_RENAMEITEM,
    SHCNF_PATHW,
    SHChangeNotify,
};
use windows::core::{Error, HSTRING, Result};

use super::Op;

pub type Id = (u64, [u8; 16]);

// FILE_SUPPORTS_OPEN_BY_FILE_ID, excluding FAT/exFAT directory slot IDs.
const STABLE_IDS: u32 = 0x0100_0000;

fn handle(file: &File) -> HANDLE {
    HANDLE(file.as_raw_handle())
}

fn stable_id(file: &File) -> Option<Id> {
    let h = handle(file);
    let mut flags = 0u32;
    unsafe { GetVolumeInformationByHandleW(h, None, None, None, Some(&mut flags), None) }.ok()?;
    if flags & STABLE_IDS == 0 {
        return None;
    }
    let mut info = FILE_ID_INFO::default();
    unsafe {
        GetFileInformationByHandleEx(
            h,
            FileIdInfo,
            (&mut info as *mut FILE_ID_INFO).cast(),
            size_of::<FILE_ID_INFO>() as u32,
        )
    }
    .ok()?;
    (info.FileId.Identifier != [0; 16]).then_some((info.VolumeSerialNumber, info.FileId.Identifier))
}

/// The item at `path` now, the link itself for a link; never a directory-slot identity.
pub fn id_of(path: &str) -> Option<Id> {
    let f = OpenOptions::new()
        .access_mode(0)
        .custom_flags((FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT).0)
        .open(path)
        .ok()?;
    stable_id(&f)
}

// Provider boundary: do not synchronously query a network share from the
// file editor. UNC and mapped network drives have no local proof contract.
fn local_path(path: &Path) -> bool {
    let Some(Component::Prefix(prefix)) = path.components().next() else {
        return false;
    };
    match prefix.kind() {
        Prefix::UNC(_, _) | Prefix::VerbatimUNC(_, _) | Prefix::DeviceNS(_) => false,
        Prefix::Disk(drive) | Prefix::VerbatimDisk(drive) => {
            let root = HSTRING::from(format!("{}:\\", char::from(drive)));
            const DRIVE_REMOTE: u32 = 4;
            unsafe { GetDriveTypeW(&root) != DRIVE_REMOTE }
        }
        Prefix::Verbatim(_) => true,
    }
}

/// Parent identity resolves the user's chosen directory itself, even when its
/// spelling passes through a junction. The held parent verifies the directory;
/// the mutation is relative to the opened source object's directory.
fn parent_id(path: &Path) -> Option<Id> {
    let f = OpenOptions::new()
        .access_mode(0)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS.0)
        .open(path)
        .ok()?;
    stable_id(&f)
}

/// The identity captured before entering the rename editor or preview. No
/// caller can construct a path-only plan or silently recapture it on commit.
#[derive(Clone, Debug)]
pub struct RenameTarget {
    path: String,
    id: Id,
    parent: Id,
}

pub fn identity_error() -> Error {
    Error::new(E_FAIL, crate::i18n::tr("err.rename_identity"))
}

impl RenameTarget {
    pub fn capture(path: &str) -> Result<Self> {
        Self::capture_many([path]).and_then(|mut v| v.pop().ok_or_else(identity_error))
    }

    /// Cache the parent identities across a selection. An unprovable item
    /// invalidates the complete intent, rather than substituting another row.
    pub fn capture_many<'a>(paths: impl IntoIterator<Item = &'a str>) -> Result<Vec<Self>> {
        let mut parents = HashMap::<PathBuf, Id>::new();
        paths
            .into_iter()
            .map(|path| {
                let p = Path::new(path);
                if !p.is_absolute() || p.file_name().is_none() {
                    return Err(identity_error());
                }
                let dir = p.parent().ok_or_else(identity_error)?;
                let parent = if let Some(&id) = parents.get(dir) {
                    id
                } else {
                    if !local_path(dir) {
                        return Err(identity_error());
                    }
                    let id = parent_id(dir).ok_or_else(identity_error)?;
                    parents.insert(dir.to_owned(), id);
                    id
                };
                Ok(Self {
                    path: path.to_owned(),
                    id: id_of(path).ok_or_else(identity_error)?,
                    parent,
                })
            })
            .collect()
    }

    pub fn path(&self) -> &str {
        &self.path
    }

    /// A successful temporary step changes the path, never the captured proof.
    pub(super) fn at(&self, path: String) -> Self {
        Self {
            path,
            ..self.clone()
        }
    }

    /// Undo already has a saved object identity. Its current parent is bound
    /// at the beginning of this undo attempt; a replacement file is not.
    pub(super) fn recorded(path: &str, id: Id) -> Result<Self> {
        if !local_path(Path::new(path)) {
            return Err(identity_error());
        }
        let dir = Path::new(path).parent().ok_or_else(identity_error)?;
        Ok(Self {
            path: path.to_owned(),
            id,
            parent: parent_id(dir).ok_or_else(identity_error)?,
        })
    }

    pub(super) fn matches_path(&self, path: &str) -> bool {
        id_of(path) == Some(self.id)
    }
}

/// One file name, not a stream or path; trims Explorer's trailing dots and
/// spaces only for a free-form single-item edit (the batch preview has
/// already validated its literal output).
pub(super) fn valid_name(name: &str) -> Result<()> {
    if !crate::item::is_file_name(name)
        || crate::archive::is_device_name(name)
        || name.ends_with(['.', ' '])
    {
        Err(ERROR_INVALID_NAME.to_hresult().into())
    } else if name.encode_utf16().count() > 255 {
        Err(ERROR_FILENAME_EXCED_RANGE.to_hresult().into())
    } else {
        Ok(())
    }
}

// C FILE_RENAME_INFORMATION with its variable name area sized for a single Win32
// filename, including the terminator. The union is zero (no replacement).
#[repr(C)]
struct RenameInfo {
    flags: u32,
    root: HANDLE,
    name_bytes: u32,
    name: [u16; 256],
}

// Verify the fixed-buffer extension against the bindings' ABI on every
// target, including 32-bit Windows.
const _: () = {
    assert!(
        std::mem::offset_of!(RenameInfo, root)
            == std::mem::offset_of!(FILE_RENAME_INFORMATION, RootDirectory)
    );
    assert!(
        std::mem::offset_of!(RenameInfo, name_bytes)
            == std::mem::offset_of!(FILE_RENAME_INFORMATION, FileNameLength)
    );
    assert!(
        std::mem::offset_of!(RenameInfo, name)
            == std::mem::offset_of!(FILE_RENAME_INFORMATION, FileName)
    );
};

fn rename_handle(file: &File, name: &str) -> Result<()> {
    let mut info = RenameInfo {
        flags: 0,
        root: HANDLE::default(),
        name_bytes: 0,
        name: [0; 256],
    };
    for (n, unit) in name.encode_utf16().enumerate() {
        info.name[n] = unit;
        info.name_bytes += 2;
    }
    // Native FILE_RENAME_INFORMATION documents this simple-leaf form:
    // RootDirectory=NULL means rename within the opened file's directory.
    // Win32 SetFileInformationByHandle can interpret a relative path via
    // process CWD instead. Do not resolve a destination path at all.
    // OpenOptions produced a synchronous handle (no FILE_FLAG_OVERLAPPED).
    let mut io = IO_STATUS_BLOCK::default();
    let status = unsafe {
        NtSetInformationFile(
            handle(file),
            &mut io,
            (&info as *const RenameInfo).cast(),
            (std::mem::offset_of!(RenameInfo, name) + info.name_bytes as usize)
                .max(size_of::<FILE_RENAME_INFORMATION>()) as u32,
            FileRenameInformation,
        )
    };
    if status.0 < 0 {
        Err(WIN32_ERROR(unsafe { RtlNtStatusToDosError(status) }).to_hresult().into())
    } else {
        Ok(())
    }
}

fn collision(e: &Error) -> bool {
    [ERROR_ALREADY_EXISTS, ERROR_FILE_EXISTS]
        .into_iter()
        .any(|code| e.code() == code.to_hresult())
}

fn numbered(name: &str, folder: bool, n: usize) -> String {
    let (stem, ext) = if folder {
        (name, "")
    } else {
        match name.rfind('.') {
            Some(i) if i > 0 => (&name[..i], &name[i..]),
            _ => (name, ""),
        }
    };
    let suffix = format!(" ({n}){ext}");
    let room = 255usize.saturating_sub(suffix.encode_utf16().count());
    let mut used = 0;
    let mut end = 0;
    for c in stem.chars() {
        used += c.len_utf16();
        if used > room {
            break;
        }
        end += c.len_utf8();
    }
    format!("{}{suffix}", &stem[..end])
}

pub(super) fn execute(target: &RenameTarget, name: &str, number_collisions: bool) -> Result<Op> {
    valid_name(name)?;
    let path = Path::new(&target.path);
    let dir = path.parent().ok_or_else(identity_error)?;
    let parent = OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES.0)
        .share_mode(FILE_SHARE_READ.0 | FILE_SHARE_WRITE.0)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS.0)
        .open(dir)?;
    if stable_id(&parent) != Some(target.parent) {
        return Err(identity_error());
    }
    let file = OpenOptions::new()
        .access_mode((DELETE | FILE_READ_ATTRIBUTES | SYNCHRONIZE).0)
        .share_mode(FILE_SHARE_READ.0 | FILE_SHARE_WRITE.0)
        .custom_flags((FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT).0)
        .open(path)?;
    if stable_id(&file) != Some(target.id) || parent_id(dir) != Some(target.parent) {
        return Err(identity_error());
    }
    let folder = file.metadata()?.is_dir();
    let mut actual = name.to_owned();
    let mut n = 2;
    loop {
        match rename_handle(&file, &actual) {
            Ok(()) => break,
            Err(e) if number_collisions && collision(&e) && n <= 1000 => {
                actual = numbered(name, folder, n);
                valid_name(&actual)?;
                n += 1;
            }
            Err(e) => return Err(e),
        }
    }
    let to = path.with_file_name(&actual).to_string_lossy().into_owned();
    drop(file);
    drop(parent);
    let before = HSTRING::from(target.path.as_str());
    let after = HSTRING::from(to.as_str());
    // Rename is now a native handle operation rather than a shell operation;
    // explicitly notify other shell views, and return the pre-mutation proof
    // for the app's undo journal. Never recapture the destination's ID.
    unsafe {
        SHChangeNotify(
            if folder {
                SHCNE_RENAMEFOLDER
            } else {
                SHCNE_RENAMEITEM
            },
            SHCNF_PATHW,
            Some(before.as_ptr().cast()),
            Some(after.as_ptr().cast()),
        );
    }
    Ok(Op::Rename {
        from: target.path.clone(),
        to,
        id: target.id,
    })
}

/// The single-item editor never replaces an existing name.
pub fn rename_exact(target: &RenameTarget, name: &str) -> Result<Op> {
    execute(target, name.trim_end_matches(['.', ' ']), false)
}

/// The existing shell progress surface for longer operations, rather than a
/// second progress UI. Cancel is observed between native rename calls.
pub(super) struct Progress(IProgressDialog);

impl Progress {
    pub(super) fn start(owner: HWND, count: usize, quiet: bool) -> Option<Self> {
        if quiet || count < 32 {
            return None;
        }
        unsafe {
            let d: IProgressDialog =
                CoCreateInstance(&CLSID_ProgressDialog, None, CLSCTX_INPROC_SERVER).ok()?;
            let _ = d.SetTitle(&HSTRING::from(crate::i18n::tr("menu.more.rename_several")));
            d.StartProgressDialog(
                Some(owner),
                None,
                PROGDLG_NORMAL | PROGDLG_AUTOTIME | PROGDLG_MODAL,
                None,
            )
            .ok()?;
            Some(Self(d))
        }
    }

    pub(super) fn cancelled(&self, done: usize, count: usize) -> bool {
        unsafe {
            if done.is_multiple_of(32) || done == count {
                let _ = self.0.SetProgress64(done as u64, count as u64);
            }
            self.0.HasUserCancelled().as_bool()
        }
    }
}

impl Drop for Progress {
    fn drop(&mut self) {
        let _ = unsafe { self.0.StopProgressDialog() };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbered_collision_names_keep_the_extension_and_fit_the_limit() {
        assert_eq!(numbered("x.txt", false, 2), "x (2).txt");
        assert_eq!(numbered("x.txt", true, 2), "x.txt (2)");
        assert_eq!(numbered(".gitignore", false, 3), ".gitignore (3)");
        assert!(
            numbered(&format!("{}.txt", "界".repeat(251)), false, 2).encode_utf16().count() <= 255
        );
    }
}

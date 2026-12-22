use std::os::windows::ffi::OsStrExt;

use windows::Win32::Foundation::{
    E_ABORT,
    ERROR_FILE_TOO_LARGE,
    ERROR_INVALID_NAME,
    FILETIME,
    HWND,
    PROPERTYKEY,
};
use windows::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_SYSTEM,
    FILE_FLAGS_AND_ATTRIBUTES,
    FILE_SHARE_READ,
    MOVE_FILE_FLAGS,
    MoveFileExW,
};
use windows::Win32::System::Com::IStream;
use windows::Win32::System::Registry::{RRF_RT_ANY, RegCloseKey, RegGetValueW};
use windows::Win32::System::SystemServices::{SFGAO_FOLDER, SFGAO_HIDDEN};
use windows::Win32::System::Variant::{
    PSTF_UTC,
    VariantToBoolean,
    VariantToFileTime,
    VariantToStringAlloc,
    VariantToUInt32,
    VariantToUInt64,
};
use windows::Win32::UI::Shell::Common::{ITEMIDLIST, SHELLDETAILS, STRRET};
use windows::Win32::UI::Shell::{
    ASSOCF_NONE,
    ASSOCKEY_CLASS,
    AssocQueryKeyW,
    BHID_Stream,
    ILCombine,
    IShellFolder,
    IShellFolder2,
    IShellIconOverlay,
    IShellItem,
    SHBindToParent,
    SHCreateItemFromIDList,
    SHFILEINFOW,
    SHGDN_FORPARSING,
    SHGDN_INFOLDER,
    SHGDN_NORMAL,
    SHGDNF,
    SHGFI_PIDL,
    SHGFI_SMALLICON,
    SHGFI_SYSICONINDEX,
    SHGetFileInfoW,
};
use windows::core::{GUID, HSTRING, Interface, PCWSTR, PWSTR, Result, w};

use crate::com::{Pidl, strret_to_string};

/// One entry of a folder: its parent folder plus the child-relative PIDL.
#[derive(Clone)]
pub struct ShellItem {
    pub parent: IShellFolder,
    pub pidl: Pidl,
}

/// System image list index and the shell's overlay (0 none, 1-15) from one packed value; bit 31 stays clear, so ICON_UNKNOWN (i32::MIN) never collides.
pub fn split_icon(packed: i32) -> (i32, u32) {
    (packed & 0x00FF_FFFF, (packed as u32 >> 24) & 0xF)
}

/// A cloud file's sync state from the attributes the cloud files API sets (OneDrive Files On-Demand): 0 none or
/// unknown, `CLOUD_ONLINE` online-only (a placeholder that downloads when opened), `CLOUD_PINNED` "Always keep on
/// this device". A downloaded but unpinned file has neither bit, like a plain local file: no mark.
pub fn cloud_state(attrs: u32) -> u32 {
    const OFFLINE: u32 = 0x1000;
    const RECALL_ON_OPEN: u32 = 0x0004_0000;
    const PINNED: u32 = 0x0008_0000;
    const RECALL_ON_DATA_ACCESS: u32 = 0x0040_0000;
    if attrs & PINNED != 0 {
        CLOUD_PINNED
    } else if attrs & (RECALL_ON_DATA_ACCESS | RECALL_ON_OPEN | OFFLINE) != 0 {
        CLOUD_ONLINE
    } else {
        0
    }
}

pub const CLOUD_ONLINE: u32 = 1;
pub const CLOUD_PINNED: u32 = 2;

fn attributes(parent: &IShellFolder, child: *const ITEMIDLIST) -> Option<u32> {
    const PKEY_FILE_ATTRIBUTES: PROPERTYKEY = PROPERTYKEY {
        fmtid: GUID::from_u128(0xB725F130_47EF_101A_A5F1_02608C9EEBAC),
        pid: 13,
    };
    let f2 = parent.cast::<IShellFolder2>().ok()?;
    unsafe { VariantToUInt32(&f2.GetDetailsEx(child, &PKEY_FILE_ATTRIBUTES).ok()?).ok() }
}

/// `cloud_state` of the item at `abs`, for the icon views, which draw icons from a PIDL; 0 when its attributes
/// cannot be read.
pub fn cloud_state_at(abs: &Pidl) -> u32 {
    let mut child = std::ptr::null_mut();
    let Ok(parent) = (unsafe { SHBindToParent::<IShellFolder>(abs.as_ptr(), Some(&mut child)) })
    else {
        return 0;
    };
    attributes(&parent, child).map_or(0, cloud_state)
}

/// The cloud state `icon_index` packs in bits 28-29 when the shell gave no overlay of its own.
pub fn cloud_of(packed: i32) -> u32 {
    (packed as u32 >> 28) & 3
}

/// The shell's overlay slot (1-15; 0 none) for `child` of `parent`: shortcut arrow, sync state, shared.
// shortcut: asks the overlay handlers synchronously on the calling thread; OI_ASYNC (cache only, E_PENDING on a miss) if a big OneDrive folder stutters.
#[allow(clippy::not_unsafe_ptr_arg_deref)] // child comes from a live PIDL the caller owns; an unsafe fn would only move the unsafe block to every caller
pub fn overlay_slot(
    parent: &IShellFolder,
    child: *const windows::Win32::UI::Shell::Common::ITEMIDLIST,
) -> u32 {
    let Ok(o) = parent.cast::<IShellIconOverlay>() else {
        return 0;
    };
    let mut i = 0i32;
    match unsafe { o.GetOverlayIndex(child, &mut i) } {
        Ok(()) if (1..=15).contains(&i) => i as u32,
        _ => 0,
    }
}

/// A shortcut to `target` at `lnk` (tests only).
#[cfg(test)]
pub(crate) fn make_shortcut(target: &std::path::Path, lnk: &std::path::Path) {
    use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance, IPersistFile};
    use windows::Win32::UI::Shell::{IShellLinkW, ShellLink};
    unsafe {
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).unwrap();
        link.SetPath(&HSTRING::from(target.as_os_str())).unwrap();
        link.cast::<IPersistFile>()
            .unwrap()
            .Save(&HSTRING::from(lnk.as_os_str()), true)
            .unwrap();
    }
}

impl ShellItem {
    pub fn display_name(&self) -> String {
        self.name(SHGDN_NORMAL)
    }

    /// The name its folder lists it by, as Explorer's Name column shows it (a Recycle Bin item's display name is its
    /// original path; this is its file name).
    pub fn in_folder_name(&self) -> String {
        self.name(SHGDN_INFOLDER)
    }

    /// Full parsing name, e.g. `C:\Users` or `::{20D04FE0-...}`.
    pub fn parsing_name(&self) -> String {
        self.name(SHGDN_FORPARSING)
    }

    /// Name inside its folder with the extension the display name may hide (`a.txt`).
    pub fn file_name(&self) -> String {
        self.name(SHGDNF(SHGDN_INFOLDER.0 | SHGDN_FORPARSING.0))
    }

    fn name(&self, flags: SHGDNF) -> String {
        unsafe {
            let mut ret = STRRET::default();
            if self.parent.GetDisplayNameOf(self.pidl.as_ptr(), flags, &mut ret).is_err() {
                return String::new();
            }
            strret_to_string(&mut ret, self.pidl.as_ptr())
        }
    }

    /// Text of one of the folder's detail columns, formatted by the shell ("12 KB", "Text Document").
    pub fn detail(&self, column: u32) -> String {
        let Ok(f2) = self.parent.cast::<IShellFolder2>() else {
            return String::new();
        };
        unsafe {
            let mut sd = SHELLDETAILS::default();
            if f2.GetDetailsOf(self.pidl.as_ptr(), column, &mut sd).is_err() {
                return String::new();
            }
            // SHELLDETAILS is packed: copy the STRRET out before taking a reference.
            let mut ret = { sd.str };
            strret_to_string(&mut ret, self.pidl.as_ptr())
        }
    }

    /// Size in bytes from PKEY_Size (0 for folders); None when the folder has no such property.
    pub fn size(&self) -> Option<u64> {
        const PKEY_SIZE: PROPERTYKEY = PROPERTYKEY {
            fmtid: GUID::from_u128(0xB725F130_47EF_101A_A5F1_02608C9EEBAC),
            pid: 12,
        };
        let f2 = self.parent.cast::<IShellFolder2>().ok()?;
        unsafe {
            let v = f2.GetDetailsEx(self.pidl.as_ptr(), &PKEY_SIZE).ok()?;
            VariantToUInt64(&v).ok()
        }
    }

    /// A property as the shell formats it for display (`GetDetailsEx` + `PropVariantToString`); None when the
    /// item has no value for it.
    pub fn property_text(&self, key: &PROPERTYKEY) -> Option<String> {
        let f2 = self.parent.cast::<IShellFolder2>().ok()?;
        unsafe {
            let v = f2.GetDetailsEx(self.pidl.as_ptr(), key).ok()?;
            let p = VariantToStringAlloc(&v).ok()?;
            let s = crate::com::take_cotaskmem_string(p);
            (!s.is_empty()).then_some(s)
        }
    }

    /// A boolean property (`GetDetailsEx` + `VariantToBoolean`); None when the item has no value for it.
    pub fn property_bool(&self, key: &PROPERTYKEY) -> Option<bool> {
        let f2 = self.parent.cast::<IShellFolder2>().ok()?;
        unsafe {
            let v = f2.GetDetailsEx(self.pidl.as_ptr(), key).ok()?;
            VariantToBoolean(&v).ok().map(|b| b.as_bool())
        }
    }

    /// A date property in UTC (`GetDetailsEx` + `VariantToFileTime`); None when the item has no value for it.
    pub fn property_time(&self, key: &PROPERTYKEY) -> Option<FILETIME> {
        let f2 = self.parent.cast::<IShellFolder2>().ok()?;
        unsafe {
            let v = f2.GetDetailsEx(self.pidl.as_ptr(), key).ok()?;
            VariantToFileTime(&v, PSTF_UTC).ok()
        }
    }

    /// Attributes masked by `mask` (SFGAO_* flags).
    pub fn attributes(&self, mask: u32) -> u32 {
        let mut flags = mask;
        unsafe {
            if self.parent.GetAttributesOf(&[self.pidl.as_ptr()], &mut flags).is_err() {
                return 0;
            }
        }
        flags
    }

    pub fn is_folder(&self) -> bool {
        self.attributes(SFGAO_FOLDER.0) & SFGAO_FOLDER.0 != 0
    }

    pub fn is_hidden(&self) -> bool {
        self.attributes(SFGAO_HIDDEN.0) & SFGAO_HIDDEN.0 != 0
    }

    /// Hidden and a system file: what Explorer calls a protected operating system file.
    pub fn is_protected(&self) -> bool {
        self.is_hidden() && self.file_attributes().is_some_and(|a| a & FILE_ATTRIBUTE_SYSTEM.0 != 0)
    }

    /// Whether the item shows under the two "show" settings (see [`shows`]); the system attribute is only read when it decides.
    pub fn is_shown(&self, show_hidden: bool, show_protected: bool) -> bool {
        if show_hidden && show_protected {
            return true;
        }
        let hidden = self.is_hidden();
        shows(
            hidden,
            hidden && show_hidden && !show_protected && self.is_protected(),
            show_hidden,
            show_protected,
        )
    }

    /// Index into the system small image list, the opening app's icon in place of the shell's blank page, with the
    /// shell's overlay (shortcut arrow, sync state) packed in bits 24-27 (see `split_icon`).
    /// Returns the image list handle too (same for every call).
    pub fn icon_index(&self, folder_pidl: &Pidl) -> (usize, i32) {
        unsafe {
            let abs = Pidl::from_raw(ILCombine(
                Some(folder_pidl.as_ptr()),
                Some(self.pidl.as_ptr()),
            ));
            let mut info = SHFILEINFOW::default();
            let himl = SHGetFileInfoW(
                PCWSTR(abs.as_ptr() as *const u16),
                FILE_FLAGS_AND_ATTRIBUTES(0),
                Some(&mut info),
                std::mem::size_of::<SHFILEINFOW>() as u32,
                SHGFI_PIDL | SHGFI_SYSICONINDEX | SHGFI_SMALLICON,
            );
            // The parsing name keeps the extension that "hide extensions" strips from the display name.
            let icon = crate::icons::app_fallback(info.iIcon, || {
                self.name(SHGDNF(SHGDN_INFOLDER.0 | SHGDN_FORPARSING.0))
            });
            let overlay = overlay_slot(&self.parent, self.pidl.as_ptr());
            // No sync engine overlay (OneDrive not running, or its handlers out of the 15 slots): our own mark.
            let cloud = if overlay == 0 {
                self.file_attributes().map_or(0, cloud_state)
            } else {
                0
            };
            (himl, icon | (overlay << 24) as i32 | (cloud << 28) as i32)
        }
    }

    /// FILE_ATTRIBUTE_* from PKEY_FileAttributes (the folder's cached data, no disk read for file system items).
    pub fn file_attributes(&self) -> Option<u32> {
        attributes(&self.parent, self.pidl.as_ptr())
    }

    /// Renames the item in place; the shell shows its own error UI on failure. `literal` takes `new_name` as the
    /// whole file name; otherwise it is a display name the shell puts a hidden extension back on.
    pub fn rename(&mut self, hwnd: HWND, new_name: &str, literal: bool) -> Result<()> {
        let path = self.parsing_name();
        // shell32's SetNameOf stays MAX_PATH-bound (ERROR_FILENAME_EXCED_RANGE) even in a longPathAware process.
        let long = |p: &std::path::Path| p.as_os_str().encode_wide().count() >= 260;
        let old = std::path::Path::new(&path);
        if old.is_absolute() && (long(old) || long(&old.with_file_name(new_name))) {
            return self.rename_long(&path, new_name, literal);
        }
        let wide = HSTRING::from(new_name);
        let mut out = std::ptr::null_mut();
        unsafe {
            self.parent.SetNameOf(
                Some(hwnd),
                self.pidl.as_ptr(),
                PCWSTR(wide.as_ptr()),
                if literal {
                    SHGDNF(SHGDN_INFOLDER.0 | SHGDN_FORPARSING.0)
                } else {
                    SHGDN_INFOLDER
                },
                Some(&mut out),
            )?;
            if !out.is_null() {
                self.pidl = Pidl::from_raw(out);
            }
        }
        Ok(())
    }

    /// Renames a file system item whose path is over MAX_PATH, never replacing an existing name.
    // shortcut: no conflict or error dialog here (an existing name just fails); add one if long paths get common.
    fn rename_long(&mut self, path: &str, new_name: &str, literal: bool) -> Result<()> {
        // A \\?\ path keeps trailing dots and spaces literally; Explorer drops them (and so "." and ".." go empty).
        let new_name = new_name.trim_end_matches(['.', ' ']);
        if !is_file_name(new_name) || crate::archive::is_device_name(new_name) {
            return Err(ERROR_INVALID_NAME.to_hresult().into());
        }
        let old = std::path::Path::new(path);
        let mut name = new_name.to_string();
        // A display name: the shell keeps the extension it hides.
        if !literal
            && self.display_name() != self.file_name()
            && let Some(ext) = old.extension()
        {
            name = format!("{name}.{}", ext.to_string_lossy());
        }
        let to = old.with_file_name(&name);
        unsafe {
            MoveFileExW(
                &HSTRING::from(verbatim(old)),
                &HSTRING::from(verbatim(&to)),
                MOVE_FILE_FLAGS(0),
            )?;
            let mut child = std::ptr::null_mut();
            self.parent.ParseDisplayName(
                HWND::default(),
                None,
                &HSTRING::from(name),
                None,
                &mut child,
                std::ptr::null_mut(),
            )?;
            self.pidl = Pidl::from_raw(child);
        }
        Ok(())
    }
}

/// Whether `name` is one plain file name, never a path: not empty, `.` or `..`, and without a separator, drive or
/// stream colon, wildcard, quote, angle bracket, pipe or control character.
pub fn is_file_name(name: &str) -> bool {
    !matches!(name, "" | "." | "..")
        && !name.contains(|c: char| c.is_control() || r#"\/:*?"<>|"#.contains(c))
}

/// `\\?\C:\x` or `\\?\UNC\server\share\x`: the form Win32 file calls take past MAX_PATH.
fn verbatim(p: &std::path::Path) -> String {
    let s = p.to_string_lossy();
    match s.strip_prefix(r"\\") {
        Some(_) if s.starts_with(r"\\?\") => s.into_owned(),
        Some(unc) => format!(r"\\?\UNC\{unc}"),
        None => format!(r"\\?\{s}"),
    }
}

/// The file type of `ext` (".lnk") is marked NeverShowExt: Explorer hides that extension even with extensions shown.
pub fn never_shows_ext(ext: &str) -> bool {
    unsafe {
        let Ok(key) = AssocQueryKeyW(
            ASSOCF_NONE,
            ASSOCKEY_CLASS,
            &HSTRING::from(ext),
            PCWSTR::null(),
        ) else {
            return false;
        };
        let found = RegGetValueW(
            key,
            PCWSTR::null(),
            w!("NeverShowExt"),
            RRF_RT_ANY,
            None,
            None,
            None,
        )
        .is_ok();
        let _ = RegCloseKey(key);
        found
    }
}

/// An item shows when it is not hidden, or "show hidden" is on and it is not protected (hidden and system) or
/// "show protected" is on too. Every place that filters hidden items goes through this.
pub fn shows(hidden: bool, protected: bool, show_hidden: bool, show_protected: bool) -> bool {
    !hidden || (show_hidden && (!protected || show_protected))
}

/// Writes at most `max` bytes of the item at absolute `abs` to the new file `to`, read through the stream the item's
/// folder gives (`BHID_Stream`): how a file of a place that is no file system path (an FTP server) is read. `to` must
/// not exist (nothing there is ever written over), and while it is written others may only read it. Ends with E_ABORT
/// once `stop` says so, and with ERROR_FILE_TOO_LARGE for an item of more than `max` bytes (one that grew since it was
/// listed): a part is no copy. Blocks on the network: never on the window's thread. Returns the bytes written.
pub fn copy_stream(
    abs: &Pidl,
    max: u64,
    to: &std::path::Path,
    stop: &dyn Fn() -> bool,
) -> Result<u64> {
    use std::io::Write;
    use std::os::windows::fs::OpenOptionsExt;
    let stream: IStream = unsafe {
        SHCreateItemFromIDList::<IShellItem>(abs.as_ptr())?.BindToHandler(None, &BHID_Stream)?
    };
    let mut out = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .share_mode(FILE_SHARE_READ.0)
        .open(to)?;
    let mut buf = vec![0u8; 64 * 1024];
    let mut total = 0u64;
    while total < max {
        if stop() {
            return Err(E_ABORT.into());
        }
        let want = (max - total).min(buf.len() as u64) as u32;
        let mut got = 0u32;
        unsafe { stream.Read(buf.as_mut_ptr().cast(), want, Some(&mut got)) }.ok()?;
        if got == 0 {
            break;
        }
        out.write_all(&buf[..got as usize])?;
        total += u64::from(got);
    }
    if total == max {
        let mut got = 0u32;
        unsafe { stream.Read(buf.as_mut_ptr().cast(), 1, Some(&mut got)) }.ok()?;
        if got > 0 {
            return Err(ERROR_FILE_TOO_LARGE.to_hresult().into());
        }
    }
    Ok(total)
}

/// Makes folder `path`, which must not exist yet, for the user this process runs as and the system alone (a protected
/// list: nothing inherited), so that no other account reads or changes what is put there, even in a temp folder
/// several accounts share. Fails when `path` exists.
pub fn private_dir(path: &std::path::Path) -> Result<()> {
    use windows::Win32::Foundation::{CloseHandle, HANDLE, HLOCAL, LocalFree};
    use windows::Win32::Security::Authorization::{
        ConvertSidToStringSidW,
        ConvertStringSecurityDescriptorToSecurityDescriptorW,
        SDDL_REVISION_1,
    };
    use windows::Win32::Security::{
        GetTokenInformation,
        PSECURITY_DESCRIPTOR,
        SECURITY_ATTRIBUTES,
        TOKEN_QUERY,
        TOKEN_USER,
        TokenUser,
    };
    use windows::Win32::Storage::FileSystem::CreateDirectoryW;
    use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
    unsafe {
        let mut token = HANDLE::default();
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token)?;
        // TOKEN_USER and the SID after it; u64s keep it aligned.
        let mut buf = [0u64; 64];
        let mut n = 0u32;
        let got = GetTokenInformation(
            token,
            TokenUser,
            Some(buf.as_mut_ptr().cast()),
            size_of_val(&buf) as u32,
            &mut n,
        );
        let _ = CloseHandle(token);
        got?;
        let mut sid = PWSTR::null();
        ConvertSidToStringSidW((*buf.as_ptr().cast::<TOKEN_USER>()).User.Sid, &mut sid)?;
        let user = sid.to_string();
        let _ = LocalFree(Some(HLOCAL(sid.0.cast())));
        let sddl = HSTRING::from(format!("D:P(A;OICI;FA;;;{})(A;OICI;FA;;;SY)", user?));
        let mut sd = PSECURITY_DESCRIPTOR::default();
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            &sddl,
            SDDL_REVISION_1,
            &mut sd,
            None,
        )?;
        let sa = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: sd.0,
            bInheritHandle: false.into(),
        };
        let made = CreateDirectoryW(&HSTRING::from(path.as_os_str()), Some(&sa));
        let _ = LocalFree(Some(HLOCAL(sd.0)));
        made
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_private_dir_is_made_fresh_and_its_copies_are_never_written_over() {
        let dir = std::env::temp_dir().join(format!("rexplorer-private-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        private_dir(&dir).unwrap();
        assert!(
            private_dir(&dir).is_err(),
            "one that is there already is never taken"
        );
        // Its list: the user and the system, nothing inherited (icacls marks a protected list with no (I) entries).
        let out = std::process::Command::new("icacls").arg(&dir).output().unwrap();
        let text = String::from_utf8_lossy(&out.stdout).to_string();
        let entries: Vec<&str> = text.lines().filter(|l| l.contains("(F)")).collect();
        assert_eq!(entries.len(), 2, "{text}");
        assert!(!text.contains("(I)"), "{text}");
        let _com = crate::com::ComInit::sta();
        let src = dir.with_extension("src.txt");
        std::fs::write(&src, "new").unwrap();
        let mut abs = std::ptr::null_mut();
        unsafe {
            windows::Win32::UI::Shell::SHParseDisplayName(
                &HSTRING::from(src.as_os_str()),
                None,
                &mut abs,
                0,
                None,
            )
        }
        .unwrap();
        let pidl = unsafe { Pidl::from_raw(abs) };
        let file = dir.join("1.txt");
        std::fs::write(&file, "planted").unwrap();
        assert!(
            copy_stream(&pidl, 10, &file, &|| false).is_err(),
            "a file already there is not written over"
        );
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "planted");
        assert_eq!(
            copy_stream(&pidl, 10, &dir.join("2.txt"), &|| false).unwrap(),
            3
        );
        assert_eq!(std::fs::read_to_string(dir.join("2.txt")).unwrap(), "new");
        assert_eq!(
            copy_stream(&pidl, 3, &dir.join("3.txt"), &|| false).unwrap(),
            3,
            "exactly the limit"
        );
        let over = copy_stream(&pidl, 2, &dir.join("4.txt"), &|| false);
        assert_eq!(
            over.map_err(|e| e.code()),
            Err(ERROR_FILE_TOO_LARGE.to_hresult()),
            "more than the limit is no copy"
        );
        let _ = std::fs::remove_file(&src);
        let _ = std::fs::remove_dir_all(&dir);
    }
    use crate::com::ComInit;
    use crate::folder::ShellFolder;

    #[test]
    fn shows_over_the_eight_cases() {
        // (hidden, protected, show_hidden, show_protected) -> shown; a protected item is always hidden too.
        let cases = [
            (false, false, false, false, true),
            (false, false, true, true, true),
            (true, false, false, false, false),
            (true, false, true, false, true),
            (true, true, false, true, false),
            (true, true, true, false, false),
            (true, true, true, true, true),
            (false, false, false, true, true),
        ];
        for (h, p, sh, sp, want) in cases {
            assert_eq!(
                shows(h, p, sh, sp),
                want,
                "hidden={h} protected={p} show_hidden={sh} show_protected={sp}"
            );
        }
    }

    #[test]
    fn verbatim_paths_for_drives_and_shares() {
        use std::path::Path;
        assert_eq!(verbatim(Path::new(r"C:\a\b.txt")), r"\\?\C:\a\b.txt");
        assert_eq!(
            verbatim(Path::new(r"\\srv\share\b.txt")),
            r"\\?\UNC\srv\share\b.txt"
        );
        assert_eq!(verbatim(Path::new(r"\\?\C:\a")), r"\\?\C:\a");
    }

    #[test]
    fn is_file_name_takes_only_a_plain_name() {
        for ok in ["a.txt", "new (1).jpg", "..a", "a..", ".hidden", "a b", "ñ.md"] {
            assert!(is_file_name(ok), "{ok:?}");
        }
        for bad in [
            "",
            ".",
            "..",
            r"..\x.jpg",
            r"sub\y.jpg",
            "a/b",
            "a:b",
            r"C:\x",
            "a*b",
            "a?b",
            "a\"b",
            "a<b",
            "a>b",
            "a|b",
            "a\tb",
            "a\0b",
        ] {
            assert!(!is_file_name(bad), "{bad:?}");
        }
    }

    #[test]
    fn split_icon_round_trip() {
        assert_eq!(split_icon(5 | (2 << 24)), (5, 2));
        assert_eq!(split_icon(0x00FF_FFFF), (0xFF_FFFF, 0));
        assert!((15u32 << 24) as i32 > 0);
    }

    #[test]
    fn cloud_states_from_attributes_and_their_packing() {
        // FILE_ATTRIBUTE_ARCHIVE alone, a pinned file, online-only placeholders (data access, open, offline), and
        // pinned winning over a recall bit while it downloads.
        assert_eq!(cloud_state(0x20), 0);
        assert_eq!(cloud_state(0x20 | 0x0008_0000), CLOUD_PINNED);
        assert_eq!(cloud_state(0x20 | 0x0040_0000), CLOUD_ONLINE);
        assert_eq!(cloud_state(0x10 | 0x0004_0000), CLOUD_ONLINE);
        assert_eq!(cloud_state(0x1000), CLOUD_ONLINE);
        assert_eq!(cloud_state(0x0008_0000 | 0x0040_0000), CLOUD_PINNED);
        // An unpinned (being freed) file with its data still local: no mark.
        assert_eq!(cloud_state(0x0010_0000), 0);
        // Bits 28-29 carry it next to the index and overlay; bit 31 stays clear.
        let packed = 0x00AB_CDEF | (3 << 24) | (CLOUD_PINNED << 28) as i32;
        assert_eq!(
            (split_icon(packed), cloud_of(packed)),
            ((0xAB_CDEF, 3), CLOUD_PINNED)
        );
        assert!(packed > 0 && cloud_of(5) == 0);
    }

    #[test]
    fn shortcut_has_an_overlay_and_a_text_file_not() {
        let _c = ComInit::sta();
        let dir = std::env::temp_dir().join(format!("rexplorer-overlay-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("t.txt"), b"x").unwrap();
        make_shortcut(&dir.join("t.txt"), &dir.join("t.lnk"));
        let f = ShellFolder::parse(dir.to_str().unwrap()).unwrap();
        let items = f.enumerate().unwrap();
        let overlay = |name: &str| {
            items
                .iter()
                .find(|i| i.file_name() == name)
                .map(|i| split_icon(i.icon_index(&f.pidl).1).1)
        };
        let (lnk, txt) = (overlay("t.lnk"), overlay("t.txt"));
        let _ = std::fs::remove_dir_all(&dir);
        assert!(
            lnk.unwrap() > 0,
            "the shortcut arrow overlay (absent if the Shell Icons 29 override removed it)"
        );
        assert_eq!(txt, Some(0));
    }
}

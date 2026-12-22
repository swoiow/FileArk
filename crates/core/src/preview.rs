//! Hosts the IPreviewHandler objects the Explorer preview pane uses, and classifies what to preview.
use std::path::Path;

use windows::Win32::Foundation::{E_FAIL, HWND, RECT};
use windows::Win32::Storage::FileSystem::FILE_ATTRIBUTE_NORMAL;
use windows::Win32::System::Com::{
    CLSCTX_LOCAL_SERVER,
    CLSIDFromString,
    CoCreateInstance,
    STGM_READ,
    STGM_SHARE_DENY_NONE,
};
use windows::Win32::UI::Shell::PropertiesSystem::{IInitializeWithFile, IInitializeWithStream};
use windows::Win32::UI::Shell::{
    ASSOCF,
    ASSOCSTR_SHELLEXTENSION,
    AssocQueryStringW,
    IInitializeWithItem,
    IPreviewHandler,
    IShellItem,
    SHCreateItemFromParsingName,
    SHCreateStreamOnFileEx,
};
use windows::core::{Error, GUID, HSTRING, Interface, PCWSTR, PWSTR, Result, w};

#[derive(Debug, PartialEq)]
pub enum Kind {
    Text,
    Image,
    Handler,
    None,
}

const TEXT_EXTS: &[&str] = &[
    "txt",
    "md",
    "markdown",
    "csv",
    "tsv",
    "json",
    "toml",
    "yaml",
    "yml",
    "ini",
    "cfg",
    "conf",
    "log",
    "xml",
    "html",
    "htm",
    "css",
    "scss",
    "js",
    "mjs",
    "ts",
    "tsx",
    "jsx",
    "rs",
    "py",
    "rb",
    "php",
    "go",
    "java",
    "kt",
    "c",
    "h",
    "cc",
    "cpp",
    "hpp",
    "cs",
    "swift",
    "lua",
    "sh",
    "bash",
    "zsh",
    "ps1",
    "psm1",
    "bat",
    "cmd",
    "sql",
    "r",
    "m",
    "mm",
    "pl",
    "gradle",
    "dockerfile",
    "makefile",
    "gitignore",
    "editorconfig",
    "env",
];
const IMAGE_EXTS: &[&str] = &[
    "png", "jpg", "jpeg", "gif", "bmp", "webp", "ico", "tif", "tiff", "heic", "heif", "avif", "jxl",
];

/// Whether `ext` ("png" or ".png", any case) is an image type.
pub fn is_image(ext: &str) -> bool {
    IMAGE_EXTS.contains(&ext.trim_start_matches('.').to_ascii_lowercase().as_str())
}

/// Whether the hover prefetch may load `ext`: text and light images only, by extension (no registry access).
pub fn prefetchable(ext: &str) -> bool {
    let e = ext.trim_start_matches('.').to_ascii_lowercase();
    TEXT_EXTS.contains(&e.as_str())
        || matches!(
            e.as_str(),
            "png" | "jpg" | "jpeg" | "gif" | "bmp" | "webp" | "ico"
        )
}

/// Classifies `ext` ("rs" or ".rs", any case); the Handler arm queries the registry.
pub fn kind(ext: &str) -> Kind {
    let e = ext.trim_start_matches('.').to_ascii_lowercase();
    if TEXT_EXTS.contains(&e.as_str()) {
        Kind::Text
    } else if is_image(&e) {
        Kind::Image
    } else if handler_clsid(&e).is_some() {
        Kind::Handler
    } else {
        Kind::None
    }
}

/// CLSID of the registered preview handler for `ext`, if any.
pub fn handler_clsid(ext: &str) -> Option<GUID> {
    let dotted = format!(".{}", ext.trim_start_matches('.'));
    let mut buf = [0u16; 128];
    let mut len = buf.len() as u32;
    unsafe {
        AssocQueryStringW(
            ASSOCF(0),
            ASSOCSTR_SHELLEXTENSION,
            &HSTRING::from(dotted),
            w!("{8895b1c6-b41f-4c1c-a562-0d564250836f}"),
            Some(PWSTR(buf.as_mut_ptr())),
            &mut len,
        )
        .ok()
        .ok()?;
        CLSIDFromString(PCWSTR(buf.as_ptr())).ok()
    }
}

/// The file came from the Internet (3) or Restricted (4) zone: its Mark-of-the-Web says so, or it sits on a share
/// in that zone (a server chooses whether to serve the mark, so the place is asked first, without opening the
/// file). Explorer stopped previewing those (handlers fetch what the document references); the caller shows the
/// thumbnail and caption instead.
fn internet_zone(path: &Path) -> bool {
    crate::com::path_zone(path).is_some_and(|z| z >= 3)
        || std::fs::read_to_string(format!("{}:Zone.Identifier", path.display()))
            .is_ok_and(|z| z.lines().any(|l| matches!(l.trim(), "ZoneId=3" | "ZoneId=4")))
}

/// A live preview handler hosted in a parent window; unloaded on drop.
pub struct Preview {
    handler: IPreviewHandler,
}

/// Creates the extension's preview handler, initializes it with `path` and previews into `host`.
pub fn open(path: &Path, host: HWND, rect: RECT) -> Result<Preview> {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .ok_or_else(|| Error::new(E_FAIL, "file has no extension"))?;
    let clsid = handler_clsid(ext)
        .ok_or_else(|| Error::new(E_FAIL, format!("no preview handler for .{ext}")))?;
    if internet_zone(path) {
        return Err(Error::new(E_FAIL, "internet zone file: no handler preview"));
    }
    unsafe {
        // Out of process only (Explorer isolates handlers in prevhost.exe); never load a third-party DLL here.
        let handler: IPreviewHandler = CoCreateInstance(&clsid, None, CLSCTX_LOCAL_SERVER)?;
        let wide = HSTRING::from(path.as_os_str());
        let mode = STGM_READ.0;
        if let Ok(init) = handler.cast::<IInitializeWithStream>() {
            let stream = SHCreateStreamOnFileEx(
                &wide,
                (STGM_READ | STGM_SHARE_DENY_NONE).0,
                FILE_ATTRIBUTE_NORMAL.0,
                false,
                None,
            )?;
            init.Initialize(&stream, mode)?;
        } else if let Ok(init) = handler.cast::<IInitializeWithFile>() {
            init.Initialize(&wide, mode)?;
        } else if let Ok(init) = handler.cast::<IInitializeWithItem>() {
            let item: IShellItem = SHCreateItemFromParsingName(&wide, None)?;
            init.Initialize(&item, mode)?;
        } else {
            return Err(Error::new(
                E_FAIL,
                "handler has no IInitializeWith* interface",
            ));
        }
        handler.SetWindow(host, &rect)?;
        // Preview owns the handler from here so Drop unloads it even if DoPreview fails.
        let preview = Preview { handler };
        preview.handler.DoPreview()?;
        Ok(preview)
    }
}

impl Preview {
    pub fn set_rect(&self, rect: RECT) -> Result<()> {
        unsafe { self.handler.SetRect(&rect) }
    }

    pub fn set_focus(&self) -> Result<()> {
        unsafe { self.handler.SetFocus() }
    }
}

impl Drop for Preview {
    fn drop(&mut self) {
        let _ = unsafe { self.handler.Unload() };
    }
}

#[cfg(test)]
#[path = "preview_tests.rs"]
mod tests;

//! Windows Shell workloads using FileArk's existing core APIs. Fixtures are
//! generated locally by the benchmark driver; no user folders or remote paths.
use std::path::Path;

use rexplorer_core::{
    com::{ComInit, Pidl},
    folder::ShellFolder,
    images,
};
use windows::Win32::Graphics::Gdi::{BITMAP, DeleteObject, GetObjectW, HBITMAP};
use windows::Win32::UI::Shell::{SHParseDisplayName, SIIGBF_RESIZETOFIT, SIIGBF_THUMBNAILONLY};
use windows::core::HSTRING;

use crate::{
    Outcome,
    sched::{self, Mode},
};

const SHELL_TASKS: usize = 128;
const FILES_PER_DIR: usize = 128;
const VISIBLE: usize = 64;
const THUMB_TASKS: usize = 128;

/// Enumerate all fixture items and resolve the metadata of its first 64
/// visible rows. Every task validates the complete count and each resolved
/// item. The checksum uses verified work counts and indices, not arbitrary
/// Shell ordering (which need not be the same across repeated opens).
pub fn shell(root: &Path, mode: Mode, workers: usize) -> Outcome {
    sched::run(mode, workers, SHELL_TASKS, ComInit::mta, |i, _com| {
        let path = root.join(format!("d{}", i % 16));
        let folder = ShellFolder::parse(&path.to_string_lossy()).expect("open generated folder");
        let items = folder.enumerate().expect("enumerate generated folder");
        assert_eq!(items.len(), FILES_PER_DIR, "generated folder item count");

        let mut verified = 0u64;
        for item in items.iter().take(VISIBLE) {
            assert!(!item.is_folder(), "fixture contains only regular files");
            assert!(
                item.is_shown(false, false),
                "fixture contains only visible files"
            );
            let name = item.file_name();
            let shown = item.in_folder_name();
            let parsing = item.parsing_name();
            assert!(!name.is_empty() && !shown.is_empty() && !parsing.is_empty());
            assert!(
                Path::new(&parsing).file_name().is_some_and(|n| n.eq_ignore_ascii_case(&name)),
                "Shell filename differs from parsing path"
            );
            verified += 1;
        }
        assert_eq!(verified, VISIBLE as u64);
        // Every task contributes a nonzero value based on verified work.
        ((i as u64 + 1) << 32) | ((items.len() as u64) << 16) | verified
    })
}

struct Bitmap(HBITMAP);
impl Drop for Bitmap {
    fn drop(&mut self) {
        let _ = unsafe { DeleteObject(self.0.into()) };
    }
}

/// Request real content thumbnails for the generated BMP files, never an icon
/// fallback. Repeated images exercise the native provider/cache as a real app
/// does; warm/cache measurements must be interpreted accordingly. COM and GDI
/// handles stay on the worker thread and are released for each task.
pub fn thumbnail(root: &Path, mode: Mode, workers: usize) -> Outcome {
    sched::run(mode, workers, THUMB_TASKS, ComInit::sta, |i, _com| {
        let path = root.join("media").join(format!("i{}.bmp", i % 32));
        let mut raw = std::ptr::null_mut();
        unsafe {
            SHParseDisplayName(&HSTRING::from(path.as_os_str()), None, &mut raw, 0, None)
                .expect("parse generated BMP");
        }
        let pidl = unsafe { Pidl::from_raw(raw) };
        let bmp = Bitmap(
            images::image(&pidl, 96, SIIGBF_THUMBNAILONLY | SIIGBF_RESIZETOFIT)
                .expect("request generated BMP content thumbnail"),
        );
        assert!(!bmp.0.is_invalid());
        let mut meta = BITMAP::default();
        let got = unsafe {
            GetObjectW(
                bmp.0.into(),
                std::mem::size_of::<BITMAP>() as i32,
                Some((&mut meta as *mut BITMAP).cast()),
            )
        };
        assert!(
            got > 0 && meta.bmWidth > 0 && meta.bmHeight != 0,
            "thumbnail bitmap is valid"
        );
        ((i as u64 + 1) << 32)
            | ((meta.bmWidth as u64) << 16)
            | u64::from(meta.bmHeight.unsigned_abs())
    })
}

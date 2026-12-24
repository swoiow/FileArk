//! One-time import of the former downstream profile. No live reads from
//! the legacy directory after cutover, no changes to its files or registration.

use std::fs::{self, File, Metadata};
use std::io::{self, Read};
use std::path::{Path, PathBuf};

pub(super) const LEGACY: &str = "rexplorer";
const MAX_ENTRIES: usize = 20_000;
const MAX_BYTES: u64 = 256 * 1024 * 1024;
const MAX_FILE: u64 = 64 * 1024 * 1024;

const ROOT_FILES: &[&str] = &[
    "settings.ini",
    "settings.ini.bad",
    "session.txt",
    "folders.txt",
    "tags.txt",
    "window.txt",
    "recent.txt",
    "searches.txt",
    "home_hidden.txt",
    "context-menu.ini",
    "desktop-icons.txt",
    "known_hosts",
    "last-folder.txt",
];

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

fn is_link(meta: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        // Includes junctions and other reparse points, not just symbolic links.
        meta.file_attributes() & 0x400 != 0 || meta.file_type().is_symlink()
    }
    #[cfg(not(windows))]
    {
        meta.file_type().is_symlink()
    }
}

fn directory(path: &Path) -> io::Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(m) if m.is_dir() && !is_link(&m) => Ok(true),
        Ok(_) => Err(invalid("profile path is not a plain directory")),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

#[derive(Default)]
struct Budget {
    entries: usize,
    bytes: u64,
}

impl Budget {
    fn entry(&mut self) -> io::Result<()> {
        self.entries += 1;
        if self.entries > MAX_ENTRIES {
            return Err(invalid("legacy profile exceeds migration entry limit"));
        }
        Ok(())
    }

    fn copy(&mut self, from: &Path, to: &Path) -> io::Result<()> {
        let meta = fs::symlink_metadata(from)?;
        if !meta.is_file() || is_link(&meta) {
            return Err(invalid(
                "legacy profile contains a linked or non-regular file",
            ));
        }
        let limit = MAX_FILE.min(MAX_BYTES.saturating_sub(self.bytes));
        if meta.len() > limit {
            return Err(invalid("legacy profile exceeds migration byte limit"));
        }
        let mut options = fs::OpenOptions::new();
        options.read(true);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            options.custom_flags(0x0020_0000); // FILE_FLAG_OPEN_REPARSE_POINT
        }
        let input = options.open(from)?;
        let opened = input.metadata()?;
        if !opened.is_file() || is_link(&opened) || opened.len() > limit {
            return Err(invalid("legacy profile file changed during migration"));
        }
        let mut output = File::create_new(to)?;
        let copied = io::copy(&mut input.take(limit + 1), &mut output)?;
        if copied > limit || copied != opened.len() {
            return Err(invalid(
                "legacy profile file changed or exceeded migration budget",
            ));
        }
        output.sync_all()?;
        self.bytes += copied;
        Ok(())
    }
}

fn ini_files(from: &Path, to: &Path, budget: &mut Budget) -> io::Result<()> {
    if !directory(from)? {
        return Ok(());
    }
    fs::create_dir(to)?;
    for entry in fs::read_dir(from)? {
        budget.entry()?;
        let entry = entry?;
        if entry.path().extension().is_some_and(|x| x.eq_ignore_ascii_case("ini")) {
            budget.copy(&entry.path(), &to.join(entry.file_name()))?;
        }
    }
    Ok(())
}

fn icons(from: &Path, to: &Path, budget: &mut Budget) -> io::Result<()> {
    if !directory(from)? {
        return Ok(());
    }
    fs::create_dir(to)?;
    for entry in fs::read_dir(from)? {
        budget.entry()?;
        let entry = entry?;
        let source = entry.path();
        let meta = fs::symlink_metadata(&source)?;
        if is_link(&meta) {
            return Err(invalid("legacy icon theme is linked"));
        }
        if !meta.is_dir() {
            continue;
        }
        let dest = to.join(entry.file_name());
        fs::create_dir(&dest)?;
        for item in fs::read_dir(source)? {
            budget.entry()?;
            let item = item?;
            let path = item.path();
            if item.file_name() == "system-icons.txt"
                || path.extension().is_some_and(|x| x.eq_ignore_ascii_case("png"))
            {
                budget.copy(&path, &dest.join(item.file_name()))?;
            }
        }
    }
    Ok(())
}

fn copy_profile(from: &Path, to: &Path) -> io::Result<()> {
    let mut budget = Budget::default();
    for entry in fs::read_dir(from)? {
        budget.entry()?;
        let entry = entry?;
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        let src = entry.path();
        let dst = to.join(name);
        if ROOT_FILES.contains(&name) || (name.starts_with("visits-") && name.ends_with(".txt")) {
            budget.copy(&src, &dst)?;
        } else if matches!(name, "themes" | "lang") {
            ini_files(&src, &dst, &mut budget)?;
        } else if name == "icons" {
            icons(&src, &dst, &mut budget)?;
        }
    }
    Ok(())
}

/// A staging directory owned by this invocation. Drop never touches the
/// legacy profile or an existing destination.
struct Staging(PathBuf, bool);
impl Drop for Staging {
    fn drop(&mut self) {
        if !self.1 {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
}

fn staging(parent: &Path) -> io::Result<Staging> {
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    for i in 0..32 {
        let p = parent.join(format!(
            "filebox-migrate-{}-{nonce:x}-{i}",
            std::process::id()
        ));
        match fs::create_dir(&p) {
            Ok(()) => return Ok(Staging(p, false)),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "could not reserve migration stage",
    ))
}

/// Caller serializes all Filebox startups. The old profile remains untouched.
pub(super) fn migrate_at(parent: &Path) -> io::Result<bool> {
    let target = parent.join(crate::PRODUCT_DIR);
    let legacy = parent.join(LEGACY);
    if directory(&target)? || !directory(&legacy)? {
        return Ok(false);
    }
    let mut stage = staging(parent)?;
    copy_profile(&legacy, &stage.0)?;
    if directory(&target)? {
        return Ok(false);
    }
    fs::rename(&stage.0, &target)?;
    // The stage no longer exists; prevent even an attempted second removal
    // of its old name after the atomic publish.
    stage.1 = true;
    Ok(true)
}

#[cfg(test)]
#[path = "migration_tests.rs"]
mod tests;

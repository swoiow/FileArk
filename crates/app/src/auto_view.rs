//! Automatic view by folder composition: a pure classifier over measured file-type
//! counts. Composition is the measurement; the suggestion is arithmetic, testable with
//! mock counts (POLICY, Measurement boundary). A user's remembered folder view always
//! wins: the caller consults this only when no memory or place default applies.

use crate::layout::Density;
use crate::views::View;

/// What composition suggests: the view, and the density the layout solver should use
/// for it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Suggestion {
    pub view: View,
    pub density: Density,
}

/// Below this many files the whole folder is visible at a glance in any view, and a
/// composition guess from a handful of files is noise; do not intervene.
const MIN_FILES: usize = 12;
/// A type family must clearly dominate, not merely lead: at 60 % the folder reads as
/// "a pictures folder" / "a documents folder" to its owner; near 50/50 it is mixed
/// and the current view is as good a guess as any.
const DOMINANT: usize = 60; // percent
/// Compact rows pay off when scrolling is the cost, which needs a long list; a short
/// documents folder keeps the roomier default.
const COMPACT_MIN_FILES: usize = 40;

// Keep the previous media classification intact. Only pictures for which
// the icon view normally requests thumbnails count toward label-free
// galleries (e.g. SVG or video still counts as media, not as a picture).
const PICTURES: &[&str] = &[
    "jpg", "jpeg", "png", "gif", "bmp", "webp", "heic", "heif", "avif", "tif", "tiff",
];
const MEDIA: &[&str] = &["svg", "mp4", "mkv", "mov", "avi", "webm", "wmv"];
const DOC_CODE: &[&str] = &[
    "txt", "md", "pdf", "doc", "docx", "xls", "xlsx", "ppt", "pptx", "odt", "csv", "rs", "py",
    "js", "ts", "tsx", "jsx", "go", "c", "h", "cpp", "hpp", "cs", "java", "json", "toml", "yaml",
    "yml", "ini", "html", "css", "sh", "ps1",
];

/// Counts of one folder's files by family. Folders themselves are not counted: a
/// folder of subfolders has no composition to read.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Composition {
    pub files: usize,
    pub media: usize,
    pub pictures: usize,
    pub doc_code: usize,
}

impl Composition {
    /// Measure from item names: extension decides the family, case does not matter,
    /// and a name with no extension is an unclassified file. Test-only:
    /// live callers cache each file's family rather than collecting names.
    #[cfg(test)]
    pub(crate) fn of<'a>(names: impl IntoIterator<Item = &'a str>) -> Composition {
        let mut c = Composition::default();
        for name in names {
            c.add(name);
        }
        c
    }

    /// One file from the cached classification (no Shell or name lookups).
    pub(crate) fn add_family(&mut self, family: FileFamily) {
        self.files += 1;
        match family {
            FileFamily::Picture => {
                self.media += 1;
                self.pictures += 1;
            }
            FileFamily::Media => self.media += 1,
            FileFamily::DocCode => self.doc_code += 1,
            FileFamily::Other => {}
        }
    }

    pub(crate) fn remove_family(&mut self, family: FileFamily) {
        self.files = self.files.saturating_sub(1);
        match family {
            FileFamily::Picture => {
                self.media = self.media.saturating_sub(1);
                self.pictures = self.pictures.saturating_sub(1);
            }
            FileFamily::Media => self.media = self.media.saturating_sub(1),
            FileFamily::DocCode => self.doc_code = self.doc_code.saturating_sub(1),
            FileFamily::Other => {}
        }
    }

    #[cfg(test)]
    pub(crate) fn add(&mut self, name: &str) {
        self.add_family(FileFamily::of_name(name));
    }
}

/// A file's name-derived family is measured once at enumeration and retained
/// as a small value, rather than retaining all the file names.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FileFamily {
    Picture,
    Media,
    DocCode,
    Other,
}

impl FileFamily {
    pub(crate) fn of_name(name: &str) -> Self {
        let file = name.rsplit(['\\', '/']).next().unwrap_or(name);
        let Some((_, ext)) = file.rsplit_once('.') else {
            return Self::Other;
        };
        if PICTURES.iter().any(|e| e.eq_ignore_ascii_case(ext)) {
            Self::Picture
        } else if MEDIA.iter().any(|e| e.eq_ignore_ascii_case(ext)) {
            Self::Media
        } else if DOC_CODE.iter().any(|e| e.eq_ignore_ascii_case(ext)) {
            Self::DocCode
        } else {
            Self::Other
        }
    }
}

/// Only an explicit opt-in and a wholly pictorial, unfiltered filesystem
/// listing may omit idle labels. The caller supplies the already measured
/// listing counts; unknown/unsupported source facts are a visible-name fallback.
pub(crate) fn gallery_without_idle_names(
    requested: bool,
    thumbnails: bool,
    grid: bool,
    filtered: bool,
    folders: Option<u64>,
    composition: Option<Composition>,
) -> bool {
    requested
        && thumbnails
        && grid
        && !filtered
        && folders == Some(0)
        && composition.is_some_and(|c| c.files > 0 && c.files == c.pictures)
}

/// Selection, keyboard focus, hover and an unavailable image all reveal the
/// filename in the existing geometry. No label changes its icon/checkbox slot.
pub(crate) fn show_gallery_name(
    without_idle_names: bool,
    image_available: bool,
    interaction: bool,
) -> bool {
    !without_idle_names || !image_available || interaction
}

/// The suggestion for a composition, or `None` to leave the view alone.
pub(crate) fn classify(c: Composition) -> Option<Suggestion> {
    if c.files < MIN_FILES {
        return None;
    }
    let share = |n: usize| n * 100 / c.files;
    if share(c.media) >= DOMINANT {
        // Pictures and video are recognized by looking at them: large icons, roomy rows.
        return Some(Suggestion {
            view: View::Icons,
            density: Density::Balanced,
        });
    }
    if share(c.doc_code) >= DOMINANT && c.files >= COMPACT_MIN_FILES {
        // Documents and code are recognized by name and metadata: details, compact rows.
        return Some(Suggestion {
            view: View::Details,
            density: Density::Compact,
        });
    }
    None
}

#[cfg(test)]
#[path = "auto_view_tests.rs"]
mod tests;

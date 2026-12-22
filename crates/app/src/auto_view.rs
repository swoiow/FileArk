//! Automatic view by folder composition: a pure classifier over measured file-type
//! counts. Composition is the measurement; the suggestion is arithmetic, testable with
//! mock counts (POLICY, Measurement boundary). A user's remembered folder view always
//! wins: the caller consults this only when no memory or place default applies.

use crate::layout::Density;
use crate::views::View;

/// What composition suggests: the view, and the density the layout solver should use
/// for it. Density is not wired per folder yet (see `classify`).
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

const MEDIA: &[&str] = &[
    "jpg", "jpeg", "png", "gif", "bmp", "webp", "heic", "heif", "avif", "tif", "tiff", "svg",
    "mp4", "mkv", "mov", "avi", "webm", "wmv",
];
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
    pub doc_code: usize,
}

impl Composition {
    /// Measure from item names: extension decides the family, case does not matter,
    /// and a name with no extension is an unclassified file.
    pub(crate) fn of<'a>(names: impl IntoIterator<Item = &'a str>) -> Composition {
        let mut c = Composition::default();
        for name in names {
            c.files += 1;
            let ext = name
                .rsplit(['\\', '/'])
                .next()
                .and_then(|f| f.rsplit_once('.'))
                .map(|(_, e)| e.to_lowercase());
            match ext.as_deref() {
                Some(e) if MEDIA.contains(&e) => c.media += 1,
                Some(e) if DOC_CODE.contains(&e) => c.doc_code += 1,
                _ => {}
            }
        }
        c
    }
}

/// The suggestion for a composition, or `None` to leave the view alone.
///
/// shortcut: only `view` is wired today. `density` is ready as a layout-solver input,
/// but `compact_view` is a global profile setting and there is no per-folder density
/// mechanism; applying a folder's suggestion globally would change every other tab.
/// Wire density when per-folder density exists, not before.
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
mod tests {
    use super::*;

    fn comp(files: usize, media: usize, doc_code: usize) -> Composition {
        Composition {
            files,
            media,
            doc_code,
        }
    }

    #[test]
    fn composition_counts_by_extension() {
        let c = Composition::of([
            r"C:\p\a.JPG",
            r"C:\p\b.mp4",
            r"C:\p\c.rs",
            r"C:\p\README",
            r"C:\p\d.unknownext",
        ]);
        assert_eq!(c, comp(5, 2, 1));
    }

    #[test]
    fn small_or_mixed_folders_are_left_alone() {
        assert_eq!(classify(comp(11, 11, 0)), None, "below the sample floor");
        assert_eq!(
            classify(comp(20, 10, 10)),
            None,
            "50/50 is mixed, not dominant"
        );
        assert_eq!(classify(comp(20, 11, 0)), None, "55 % does not dominate");
        assert_eq!(classify(comp(0, 0, 0)), None);
    }

    #[test]
    fn media_dominance_suggests_large_icons() {
        assert_eq!(
            classify(comp(20, 12, 0)),
            Some(Suggestion {
                view: View::Icons,
                density: Density::Balanced
            })
        );
        assert_eq!(classify(comp(12, 12, 0)).unwrap().view, View::Icons);
    }

    #[test]
    fn doc_code_dominance_needs_a_long_list_for_compact_details() {
        assert_eq!(
            classify(comp(39, 0, 39)),
            None,
            "dominant but short: keep the roomier default"
        );
        assert_eq!(
            classify(comp(40, 0, 24)),
            Some(Suggestion {
                view: View::Details,
                density: Density::Compact
            })
        );
        assert_eq!(classify(comp(100, 0, 59)), None, "59 % does not dominate");
    }
}

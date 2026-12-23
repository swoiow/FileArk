//! Pure Windows path and horizontal viewport rules for the column browser.
//! The native adapter owns filesystem capability checks and DPI measurements.

const MAX_VISIBLE: usize = 6;
const MAX_ANCESTORS: usize = 64;
const MAX_PATH_UTF16: usize = 32_767;

/// Validate the entire path, collecting only the last bounded component ends.
/// Indices are byte offsets at UTF-8 boundaries, and replacing ASCII slashes
/// preserves them.
fn ancestry_ends(path: &str) -> Option<std::collections::VecDeque<usize>> {
    let b = path.as_bytes();
    if b.len() < 3
        || b.len() > MAX_PATH_UTF16 * 3
        || !b[0].is_ascii_alphabetic()
        || b[1] != b':'
        || !matches!(b[2], b'\\' | b'/')
        || path.encode_utf16().count() > MAX_PATH_UTF16
    {
        return None;
    }
    let mut ends = std::collections::VecDeque::with_capacity(MAX_ANCESTORS);
    ends.push_back(3);
    let rest = path[3..].strip_suffix(['\\', '/']).unwrap_or(&path[3..]);
    if rest.is_empty() {
        return (path.len() == 3).then_some(ends);
    }
    let mut end = 3;
    for part in rest.split(['\\', '/']) {
        if part.is_empty()
            || part.ends_with(['.', ' '])
            || part
                .chars()
                .any(|c| c < ' ' || matches!(c, ':' | '*' | '?' | '"' | '<' | '>' | '|'))
        {
            return None;
        }
        end += part.len();
        if ends.len() == MAX_ANCESTORS {
            ends.pop_front();
        }
        ends.push_back(end);
        end += 1; // separator before the next component
    }
    Some(ends)
}

/// Inclusive ancestry of a drive-qualified Windows path, retaining at most
/// the 64 nearest prefixes. The drive root remains when it fits in that bound.
/// No UNC, device, drive-relative or parent-traversal paths. Accept both Windows
/// separators, normalizing to backslashes without ever opening a path on the host.
/// A mapped network drive is indistinguishable syntactically; callers must
/// also check the actual drive type before enumerating.
pub(super) fn ancestors(path: &str) -> Vec<String> {
    let Some(ends) = ancestry_ends(path) else {
        return Vec::new();
    };
    let normalized = path.replace('/', "\\");
    ends.into_iter().map(|end| normalized[..end].to_owned()).collect()
}

/// The active path or parent without materializing the entire ancestry.
pub(super) fn normalized_path(path: &str) -> Option<String> {
    let ends = ancestry_ends(path)?;
    Some(path[..*ends.back()?].replace('/', "\\"))
}

pub(super) fn parent_path(path: &str) -> Option<String> {
    let ends = ancestry_ends(path)?;
    let end = *ends.get(ends.len().checked_sub(2)?)?;
    Some(path[..end].replace('/', "\\"))
}

pub(super) fn is_local_drive_path(path: &str) -> bool {
    ancestry_ends(path).is_some()
}

/// Whether every component below the drive root is a plain directory, probed
/// root-first and stopping at the first one that is not. The probe is the
/// filesystem's own answer (`tree::is_plain_directory` in production): an
/// archive component, a junction, a mount point or a cloud placeholder fails
/// its own prefix, and no prefix below it is ever probed, so classification
/// cannot follow a link onto a share or into an archive handler. Unlike
/// `ancestors` this walks the whole chain, not only the nearest retained
/// prefixes: a link above the retained window still disqualifies the path.
pub(super) fn chain_plain(path: &str, mut probe: impl FnMut(&str) -> bool) -> bool {
    let Some(normal) = normalized_path(path) else {
        return false;
    };
    let mut end = 3; // drive root, never probed: it is the volume itself
    for part in normal[3..].split('\\').filter(|p| !p.is_empty()) {
        end += part.len();
        if !probe(&normal[..end]) {
            return false;
        }
        end += 1; // separator before the next component
    }
    true
}

/// Root retains its separator; ordinary columns show the final component.
pub(super) fn path_name(path: &str) -> &str {
    let stem = path.trim_end_matches(['\\', '/']);
    if stem.len() == 2 && stem.as_bytes()[1] == b':' {
        return path;
    }
    stem.rsplit(['\\', '/']).next().unwrap_or(stem)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Layout {
    /// Global index of the leftmost displayed column.
    pub first: usize,
    /// Widths in adapter units, from left to right. The adapter subtracts
    /// its own chrome before calling this function.
    pub widths: Vec<i32>,
}

/// Select a bounded contiguous window around the active column and allocate
/// whole-column widths. Prefer showing the immediate child, when it exists,
/// and use spare slots for ancestors. Explicit scrolling can shift that
/// window but cannot hide the active native list. Widths grow equally up to
/// the measured preferred size, then up to max. Beyond that the remaining
/// viewport is blank rather than stretching beyond readable proportions.
pub(super) fn layout(
    width: i32,
    count: usize,
    active: usize,
    min: i32,
    preferred: i32,
    max: i32,
    scroll_bias: Option<usize>,
) -> Layout {
    if count == 0 || width <= 0 {
        return Layout {
            first: 0,
            widths: Vec::new(),
        };
    }
    let active = active.min(count - 1);
    let min = min.max(1);
    let preferred = preferred.max(min);
    let max = max.max(preferred);
    // Prefer the measured readable column width, but show the immediate
    // child whenever two minimum-width columns fit. Never partially show
    // another column or exceed the pooled native-control budget.
    let capacity = ((width / min) as usize).max(1).min(count).min(MAX_VISIBLE);
    let wanted = ((i64::from(width) + i64::from(preferred) - 1) / i64::from(preferred)) as usize;
    let wanted = if active < count - 1 {
        wanted.max(2)
    } else {
        wanted.max(1)
    };
    let visible = wanted.min(capacity);
    let first_min = (active + 1).saturating_sub(visible);
    let first_max = active.min(count - visible);
    let default_end = if visible >= 2 && active < count - 1 {
        active + 2
    } else {
        active + 1
    };
    let first = scroll_bias
        .unwrap_or_else(|| default_end.saturating_sub(visible))
        .clamp(first_min, first_max);

    // Use i64 for all capacity arithmetic, including extreme input.
    let budget = i64::from(width).min(i64::from(max) * visible as i64);
    let base = (budget / visible as i64) as i32;
    let remainder = (budget % visible as i64) as usize;
    let widths = (0..visible).map(|i| base + i32::from(i < remainder)).collect();
    Layout { first, widths }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inclusive_windows_ancestry_is_host_independent() {
        assert_eq!(ancestors("C:\\"), ["C:\\"]);
        assert_eq!(
            ancestors("d:/中文/a b/"),
            ["d:\\", "d:\\中文", "d:\\中文\\a b"]
        );
        assert_eq!(ancestors("C:\\a\\b"), ["C:\\", "C:\\a", "C:\\a\\b"]);
        assert!(is_local_drive_path("Z:\\foo"));
        assert_eq!(path_name("C:\\"), "C:\\");
        assert_eq!(path_name("C:\\中文\\a b\\"), "a b");
    }

    #[test]
    fn chain_plain_probes_root_first_and_stops_at_the_first_bad_component() {
        // The probe stands in for the filesystem: everything is a plain
        // directory except the named component (an archive file, a junction
        // and an unreadable folder all answer the same way).
        for bad in ["C:\\a.zip", "C:\\link", "C:\\gone"] {
            let mut probed = Vec::new();
            let plain = chain_plain(&format!("{bad}\\sub\\deep"), |p| {
                probed.push(p.to_owned());
                p != bad
            });
            assert!(!plain, "{bad}");
            // Nothing below the bad component is probed: classification
            // never reaches through an archive or a link.
            assert_eq!(probed, [bad], "{bad}");
        }
        let mut probed = Vec::new();
        assert!(chain_plain("C:\\a\\b", |p| {
            probed.push(p.to_owned());
            true
        }));
        assert_eq!(probed, ["C:\\a", "C:\\a\\b"]);
        // The root is the volume itself and is never probed.
        assert!(chain_plain("C:\\", |_| panic!("root probed")));
        assert!(chain_plain("d:/a/b/", |_| true));
        // Not a drive path at all: no probing, no eligibility.
        assert!(!chain_plain("\\\\server\\share\\a", |_| panic!("probed")));
        assert!(!chain_plain("C:\\a\\..\\b", |_| panic!("probed")));
    }

    #[test]
    fn chain_plain_walks_past_the_retained_ancestry_window() {
        // Deeper than MAX_ANCESTORS, the retained prefixes no longer reach
        // the root; the chain check still starts at the first component, so
        // a link near the root cannot hide above the window.
        let deep = format!("C:\\link\\{}", "x\\".repeat(80));
        let mut probed = Vec::new();
        assert!(!chain_plain(&deep, |p| {
            probed.push(p.to_owned());
            p != "C:\\link"
        }));
        assert_eq!(probed, ["C:\\link"]);
    }

    #[test]
    fn deep_paths_are_bounded_but_validated_end_to_end() {
        let path = format!("C:\\{}", "x\\".repeat(16_000));
        let a = ancestors(&path);
        assert_eq!(a.len(), MAX_ANCESTORS);
        assert_eq!(a.last().unwrap(), path.trim_end_matches('\\'));
        assert_eq!(a[a.len() - 2].len() + 2, a.last().unwrap().len());
        assert!(!a[0].eq("C:\\"));
        assert!(is_local_drive_path(&path));
        assert!(!is_local_drive_path(&format!(
            "C:\\..\\{}",
            "x\\".repeat(16_000)
        )));
        assert!(!is_local_drive_path(&format!(
            "C:\\{}",
            "x\\".repeat(17_000)
        )));
        assert!(!is_local_drive_path(&format!(
            "C:\\{}",
            "😀".repeat(16_383)
        )));
        let utf16_boundary = format!("C:\\{}", "😀".repeat(16_382));
        assert!(is_local_drive_path(&utf16_boundary));
    }

    #[test]
    fn refuses_unsupported_or_ambiguous_paths() {
        for p in [
            "",
            "C:",
            "C:foo",
            "\\foo",
            "foo",
            "1:\\foo",
            "\\\\server\\share",
            "\\\\?\\C:\\foo",
            "\\\\.\\C:\\foo",
            "C:\\..\\foo",
            "C:\\.\\foo",
            "C:\\a\\\\b",
            "C:\\\\",
            "C:\\a\\.. ",
            "C:\\a:stream",
            "C:\\a\0b",
        ] {
            assert!(ancestors(p).is_empty(), "{p:?}");
        }
    }

    #[test]
    fn default_favors_child_with_nearest_ancestors() {
        assert_eq!(
            layout(900, 8, 5, 200, 250, 320, None),
            Layout {
                first: 3,
                widths: vec![225; 4]
            }
        );
        assert_eq!(
            layout(400, 8, 5, 200, 250, 320, None),
            Layout {
                first: 5,
                widths: vec![200; 2]
            }
        );
        assert_eq!(
            layout(600, 8, 7, 200, 250, 320, None),
            Layout {
                first: 5,
                widths: vec![200; 3]
            }
        );
    }

    #[test]
    fn measured_preference_affects_the_number_of_whole_columns() {
        assert_eq!(layout(1000, 9, 5, 100, 250, 320, None).widths.len(), 4);
        assert_eq!(layout(1000, 9, 5, 100, 350, 400, None).widths.len(), 3);
        assert_eq!(layout(210, 9, 5, 100, 300, 400, None).widths, [105, 105]);
    }

    #[test]
    fn bias_is_bounded_and_preserves_the_active_list() {
        assert_eq!(layout(600, 10, 5, 200, 250, 320, Some(0)).first, 3);
        assert_eq!(layout(600, 10, 5, 200, 250, 320, Some(usize::MAX)).first, 5);
        assert_eq!(layout(600, 10, 5, 200, 250, 320, Some(4)).first, 4);
    }

    #[test]
    fn narrow_and_extreme_viewports_are_bounded() {
        assert_eq!(layout(0, 10, 5, 200, 250, 320, None).widths, []);
        assert_eq!(
            layout(20, 10, 5, 200, 250, 320, None),
            Layout {
                first: 5,
                widths: vec![20]
            }
        );
        assert_eq!(
            layout(i32::MAX, usize::MAX, usize::MAX, 200, 250, 320, None),
            Layout {
                first: usize::MAX - 6,
                widths: vec![320; 6]
            }
        );
        assert_eq!(
            layout(i32::MAX, 3, 1, i32::MAX, 1, 1, None).widths,
            [i32::MAX]
        );
    }

    #[test]
    fn exhaustive_small_cases_hold_viewport_invariants() {
        for count in 0..12usize {
            for active in 0..count.max(1) {
                for width in -1..80 {
                    for min in [1, 7, 13] {
                        for bias in [None, Some(0), Some(active), Some(count)] {
                            let l = layout(width, count, active, min, 17, 23, bias);
                            if count == 0 || width <= 0 {
                                assert!(l.widths.is_empty());
                                continue;
                            }
                            let n = l.widths.len();
                            assert!((1..=MAX_VISIBLE).contains(&n));
                            assert!(l.first <= active && active < l.first + n);
                            assert!(l.first + n <= count);
                            assert!(l.widths.iter().all(|&w| w >= min.min(width) && w <= 23));
                            let sum = l.widths.iter().sum::<i32>();
                            assert_eq!(sum, width.min(n as i32 * 23));
                            if bias.is_none() && active + 1 < count && n >= 2 {
                                assert!(active + 1 < l.first + n);
                            }
                        }
                    }
                }
            }
        }
    }
}

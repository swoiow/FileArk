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

/// Path-scoped preferences are deliberately tab-local and bounded. They hold
/// a requested *reading width* in DIP, not current physical geometry.
#[derive(Default)]
pub(crate) struct ColumnWidths(Vec<(String, i32)>);

impl ColumnWidths {
    pub(super) fn get(&self, path: &str) -> Option<i32> {
        self.0.iter().find(|(p, _)| same_path(p, path)).map(|(_, w)| *w)
    }

    pub(super) fn set(&mut self, path: &str, dip: i32) {
        self.remove(path);
        if self.0.len() >= MAX_ANCESTORS {
            self.0.remove(0);
        }
        self.0.push((path.to_owned(), dip.max(1)));
    }

    pub(super) fn remove(&mut self, path: &str) {
        self.0.retain(|(p, _)| !same_path(p, path));
    }

    /// Forget manual intents for this branch only, including its currently
    /// offscreen ancestors. Other routes in the same tab retain their widths.
    pub(super) fn reset_branch<'a>(&mut self, paths: impl IntoIterator<Item = &'a str>) {
        for path in paths {
            self.remove(path);
        }
    }
}

/// Drive letters are case-insensitive; directories beneath a root may not be.
pub(super) fn same_path(a: &str, b: &str) -> bool {
    match (a.as_bytes().first(), b.as_bytes().first()) {
        (Some(a0), Some(b0)) => a0.eq_ignore_ascii_case(b0) && a.get(1..) == b.get(1..),
        _ => a == b,
    }
}

/// Select a readable contiguous window of whole columns. Its feasible maximum
/// uses measured minima, actual client space, path depth, and the native pool;
/// its default count uses preferred width, adding a column whenever the
/// measured maxima would otherwise leave avoidable space.
/// The active list always survives. Child/ancestor preference and explicit
/// scroll bias choose *which* columns, never a hard-coded count.
///
/// Readable widths start at min; explicit preferences consume available room
/// first, then auto columns grow fairly to preferred and max. They never
/// violate a passive column's maximum. If depth/cap/manual preferences leave
/// surplus, the active viewport owns that extra surface (including its
/// scrollbar and background), rather than leaving an orphan card margin.
/// The surplus is transient geometry, never stored as a width preference.
#[derive(Clone, Copy, Debug)]
pub(super) struct Viewport {
    pub width: i32,
    pub count: usize,
    pub active: usize,
    pub bounds: (i32, i32, i32),
    pub scroll_bias: Option<usize>,
    /// Keep both boundaries steady during an actual divider capture.
    pub frozen: Option<(usize, usize)>,
}

pub(super) fn layout(view: Viewport, manual: &[Option<i32>]) -> Layout {
    let Viewport {
        width,
        count,
        active,
        bounds: (min, preferred, max),
        scroll_bias,
        frozen,
    } = view;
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
    let capacity = ((width / min) as usize).max(1).min(count).min(MAX_VISIBLE);
    let (first, visible) = if let Some((first, n)) = frozen.filter(|&(first, n)| {
        n > 0
            && n <= capacity
            && first <= active
            && active - first < n
            && first <= count.saturating_sub(n)
    }) {
        (first, n)
    } else {
        // Preserve the established preference-driven count (ceil favors one
        // more ancestor/child if its minimum fits). A max-width remainder
        // may require a whole additional column, subject to capacity.
        let wanted =
            ((i64::from(width) + i64::from(preferred) - 1) / i64::from(preferred)) as usize;
        let need = ((i64::from(width) + i64::from(max) - 1) / i64::from(max)) as usize;
        let visible = wanted.max(need).max(if active + 1 < count { 2 } else { 1 }).min(capacity);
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
        (first, visible)
    };

    let floor = min.min(width);
    let mut widths = vec![floor; visible];
    let mut remaining = i64::from(width) - i64::from(floor) * visible as i64;
    let requested: Vec<_> = (first..first + visible)
        .map(|i| manual.get(i).copied().flatten().map(|w| w.clamp(min, max)))
        .collect();

    // Allocate in bounded stages. A round shares the remaining pixels among
    // all still-eligible columns, irrespective of path order (except the final
    // indivisible pixel). A narrow resize clamps explicit preferences without
    // erasing them; they are re-applied when the viewport becomes wide enough.
    fn grow(widths: &mut [i32], remaining: &mut i64, target: impl Fn(usize) -> i32) {
        while *remaining > 0 {
            let eligible: Vec<_> = widths
                .iter()
                .enumerate()
                .filter_map(|(i, &w)| (w < target(i)).then_some(i))
                .collect();
            if eligible.is_empty() {
                break;
            }
            let share = (*remaining / eligible.len() as i64).max(1);
            for i in eligible {
                let take = share.min(i64::from(target(i) - widths[i])).min(*remaining);
                widths[i] += take as i32;
                *remaining -= take;
                if *remaining == 0 {
                    break;
                }
            }
        }
    }
    grow(&mut widths, &mut remaining, |i| {
        requested[i].unwrap_or(floor)
    });
    grow(&mut widths, &mut remaining, |i| {
        if requested[i].is_none() {
            preferred
        } else {
            floor
        }
    });
    grow(&mut widths, &mut remaining, |i| {
        if requested[i].is_none() { max } else { floor }
    });

    // Only the active native list gets viewport-only surplus. This is not a
    // preferred read width, and therefore can't expand a future workspace.
    widths[active - first] += remaining as i32;
    Layout { first, widths }
}

/// Identity and geometry captured from the effective viewport; any change
/// invalidates a pointer gesture before it can write a different tab/path.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct CaptureStamp {
    pub tab: usize,
    pub generation: u64,
    pub listing: u64,
    pub card_width: i32,
    pub dpi: u32,
    pub bounds: (i32, i32),
    pub gap: i32,
    pub rtl: bool,
}

/// Drag a boundary between two visible columns. The total pitch is fixed;
/// every passive column keeps its readability floor/ceiling. The active
/// surface may absorb surplus (its persisted *preference* is still capped).
/// Signed delta is in logical path direction, not physical screen direction.
pub(super) fn drag_pair(
    before: [i32; 2],
    active: [bool; 2],
    delta: i32,
    min: i32,
    max: i32,
    outside_active_room: Option<i32>,
) -> [i32; 2] {
    let total = before[0].saturating_add(before[1]);
    if total < min.saturating_mul(2) {
        return before;
    }
    // With two passive neighbours, the downstream active viewport is
    // the residual owner. This makes a separator between two max-width
    // passive columns genuinely movable (one can shrink, the other stays
    // capped), without leaving a blank strip or compressing active below min.
    if let Some(room) = outside_active_room {
        let hi = max.max(min).min(total.saturating_add(room.max(0)).saturating_sub(min));
        let left = before[0].saturating_add(delta).clamp(min, hi);
        let right = total.saturating_sub(left).clamp(min, max.max(min));
        return [left, right];
    }
    let cap = |i: usize| {
        if active[i] {
            total.saturating_sub(min)
        } else {
            max.max(min)
        }
    };
    let lower = min.max(total.saturating_sub(cap(1)));
    let upper = cap(0).min(total.saturating_sub(min));
    if lower > upper {
        return before;
    }
    let left = before[0].saturating_add(delta).clamp(lower, upper);
    [left, total - left]
}

/// Physical pointer movement projected into the order of the path, also
/// when visual columns flow right-to-left.
pub(super) fn drag_delta(start: i32, now: i32, rtl: bool) -> i32 {
    if rtl {
        start.saturating_sub(now)
    } else {
        now.saturating_sub(start)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn auto_layout(
        width: i32,
        count: usize,
        active: usize,
        bounds: (i32, i32, i32),
        scroll_bias: Option<usize>,
    ) -> Layout {
        layout(
            Viewport {
                width,
                count,
                active,
                bounds,
                scroll_bias,
                frozen: None,
            },
            &[],
        )
    }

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
            auto_layout(900, 8, 5, (200, 250, 320), None),
            Layout {
                first: 3,
                widths: vec![225; 4]
            }
        );
        assert_eq!(
            auto_layout(400, 8, 5, (200, 250, 320), None),
            Layout {
                first: 5,
                widths: vec![200; 2]
            }
        );
        assert_eq!(
            auto_layout(600, 8, 7, (200, 250, 320), None),
            Layout {
                first: 5,
                widths: vec![200; 3]
            }
        );
    }

    #[test]
    fn measured_preference_controls_readable_count_within_capacity() {
        assert_eq!(
            auto_layout(1000, 9, 5, (100, 250, 320), None).widths.len(),
            4
        );
        assert_eq!(
            auto_layout(1000, 9, 5, (100, 350, 400), None).widths.len(),
            3
        );
        assert_eq!(
            auto_layout(210, 9, 5, (100, 300, 400), None).widths,
            [105, 105]
        );
    }

    #[test]
    fn bias_is_bounded_and_preserves_the_active_list() {
        assert_eq!(auto_layout(600, 10, 5, (200, 250, 320), Some(0)).first, 3);
        assert_eq!(
            auto_layout(600, 10, 5, (200, 250, 320), Some(usize::MAX)).first,
            5
        );
        assert_eq!(auto_layout(600, 10, 5, (200, 250, 320), Some(4)).first, 4);
    }

    #[test]
    fn narrow_and_extreme_viewports_are_bounded() {
        assert_eq!(auto_layout(0, 10, 5, (200, 250, 320), None).widths, []);
        assert_eq!(
            auto_layout(20, 10, 5, (200, 250, 320), None),
            Layout {
                first: 5,
                widths: vec![20]
            }
        );
        assert_eq!(
            auto_layout(i32::MAX, usize::MAX, usize::MAX, (200, 250, 320), None),
            Layout {
                first: usize::MAX - 6,
                widths: vec![320, 320, 320, 320, 320, i32::MAX - 1600]
            }
        );
        assert_eq!(
            auto_layout(i32::MAX, 3, 1, (i32::MAX, 1, 1), None).widths,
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
                            let l = auto_layout(width, count, active, (min, 17, 23), bias);
                            if count == 0 || width <= 0 {
                                assert!(l.widths.is_empty());
                                continue;
                            }
                            let n = l.widths.len();
                            assert!((1..=MAX_VISIBLE).contains(&n));
                            assert!(l.first <= active && active < l.first + n);
                            assert!(l.first + n <= count);
                            assert!(
                                l.widths.iter().enumerate().all(|(i, &w)| w >= min.min(width)
                                    && (i == active - l.first || w <= 23))
                            );
                            let sum = l.widths.iter().sum::<i32>();
                            assert_eq!(sum, width);
                            if bias.is_none() && active + 1 < count && n >= 2 {
                                assert!(active + 1 < l.first + n);
                            }
                        }
                    }
                }
            }
        }
    }
    #[test]
    fn screenshot_short_route_fills_active_surface_without_stretching_passive() {
        // 1180 px workspace, 6 px dividers, three existing path columns.
        // The extra space beyond three readable maxima belongs to active.
        let l = auto_layout(1186, 3, 2, (198, 266, 328), None);
        assert_eq!(l.first, 0);
        assert_eq!(l.widths, [328, 328, 530]);
        assert_eq!(l.widths.iter().sum::<i32>() - 6, 1180);
        // With deeper ancestry, the same client fits five readable columns.
        let deep = auto_layout(1186, 10, 9, (198, 266, 328), None);
        assert_eq!(deep.first, 5);
        assert_eq!(deep.widths.len(), 5);
        assert!(deep.widths.iter().all(|&w| (198..=328).contains(&w)));
    }

    #[test]
    fn a_whole_additional_path_column_avoids_max_width_remainder() {
        // Four columns' maxima cover 1000. Five whole columns fit the
        // minima, so don't hand active an avoidable remainder.
        let l = auto_layout(1100, 10, 9, (160, 250, 250), None);
        assert_eq!(l.widths, [220; 5]);
        assert_eq!(l.first, 5);
    }

    #[test]
    fn manual_drag_freezes_count_and_passive_peers_and_active_absorbs_surplus() {
        let view = Viewport {
            width: 1186,
            count: 3,
            active: 2,
            bounds: (198, 266, 328),
            scroll_bias: None,
            frozen: Some((0, 3)),
        };
        let before = layout(view, &[]);
        let requested = drag_pair(
            [before.widths[0], before.widths[1]],
            [false; 2],
            -100,
            198,
            328,
            Some(before.widths[2] - 198),
        );
        assert_eq!(requested, [228, 328]);
        let after = layout(view, &[Some(requested[0]), Some(requested[1]), None]);
        assert_eq!(after.widths, [228, 328, 630]);
        assert_eq!(drag_delta(100, 70, false), -30);
        assert_eq!(drag_delta(100, 70, true), 30);
        assert_eq!(
            drag_pair([250, 250], [false, true], 2000, 198, 328, None),
            [302, 198]
        );
        assert_eq!(
            drag_pair([250, 250], [false, true], -2000, 198, 328, None),
            [198, 302]
        );
        assert_eq!(
            drag_pair([198, 198], [false, true], 100, 198, 328, None),
            [198, 198]
        );

        let intents = [Some(300), Some(250), None];
        let narrow = layout(Viewport { width: 600, ..view }, &intents);
        assert_eq!(narrow.widths.iter().sum::<i32>(), 600);
        assert!(narrow.first <= 2 && 2 < narrow.first + narrow.widths.len());
        let restored = layout(view, &intents);
        assert_eq!(restored.widths[0], 300);
        assert_eq!(restored.widths[1], 250);
    }

    #[test]
    fn branch_auto_layout_reuses_solver_and_retains_other_route_intents() {
        let route = [r"C:\", r"C:\A", r"C:\A\B", r"C:\A\B\C"];
        let mut intents = ColumnWidths::default();
        for (path, width) in route.into_iter().zip([300, 180, 260, 310]) {
            intents.set(path, width);
        }
        intents.set(r"C:\Other", 260);
        intents.set(r"C:\a", 245);
        let view = Viewport {
            width: 900,
            count: route.len(),
            active: route.len() - 2,
            bounds: (160, 240, 320),
            scroll_bias: Some(0),
            frozen: None,
        };
        let widths = |intents: &ColumnWidths| route.map(|path| intents.get(path));
        assert_ne!(layout(view, &widths(&intents)), layout(view, &[]));
        intents.reset_branch(route);
        assert_eq!(layout(view, &widths(&intents)), layout(view, &[]));
        assert_eq!(intents.get(r"C:\Other"), Some(260));
        // Only DOS drive-letter case is insensitive.
        assert_eq!(intents.get(r"C:\a"), Some(245));
    }

    #[test]
    fn capture_stamp_detects_every_owner_or_projection_change() {
        let s = CaptureStamp {
            tab: 7,
            generation: 2,
            listing: 9,
            card_width: 1000,
            dpi: 96,
            bounds: (198, 328),
            gap: 6,
            rtl: false,
        };
        for changed in [
            CaptureStamp { tab: 8, ..s },
            CaptureStamp { generation: 3, ..s },
            CaptureStamp { listing: 10, ..s },
            CaptureStamp {
                card_width: 999,
                ..s
            },
            CaptureStamp { dpi: 120, ..s },
            CaptureStamp {
                bounds: (220, 360),
                ..s
            },
            CaptureStamp { gap: 8, ..s },
            CaptureStamp { rtl: true, ..s },
        ] {
            assert_ne!(s, changed);
        }
        let mut widths = ColumnWidths::default();
        widths.set(r"C:\A", 240);
        assert_eq!(widths.get(r"c:\A"), Some(240));
        assert_eq!(widths.get(r"c:\a"), None);
        for i in 0..MAX_ANCESTORS {
            widths.set(&format!(r"C:\{i}"), 200);
        }
        assert_eq!(widths.0.len(), MAX_ANCESTORS);
        assert!(widths.get(r"C:\A").is_none());
        widths.remove(r"c:\0");
        assert!(widths.get(r"C:\0").is_none());
    }
}

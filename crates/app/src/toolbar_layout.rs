//! Pure toolbar projection in the same physical pixels as its measured labels.
//! Logical commands are not removed: only their visible presentation changes.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    Command(u16),
    Separator,
    Spacer,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Slot {
    pub kind: Kind,
    pub group: Option<usize>,
    /// Zero for a business-hidden command; not an overflow request.
    pub full: i32,
    pub compact: i32,
    pub bare: i32,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Plan {
    pub lefts: Vec<i32>,
    pub widths: Vec<i32>,
    /// Width before labels or commands collapse, used for the navigation and tools band.
    pub need: i32,
}

/// Group gaps apply between occupied slots only. Hidden/overflowed commands
/// do not leave phantom gaps or consume an accessible hit target.
pub(super) fn edges(widths: &[i32], groups: &[Option<usize>], gap: i32) -> (Vec<i32>, i32) {
    let mut x = 0;
    let mut prior: Option<Option<usize>> = None;
    let mut lefts = Vec::with_capacity(widths.len());
    for (&width, &group) in widths.iter().zip(groups) {
        if width > 0 {
            if let Some(previous) = prior
                && previous != group
                && (group.is_some() || previous.is_some())
            {
                x += gap;
            }
            prior = Some(group);
        }
        lefts.push(x);
        x += width;
    }
    (lefts, x)
}

/// Drop leading/trailing separators and collapse adjacent separators after a
/// whole group disappears. This preserves the original order of commands.
fn prune_separators(slots: &[Slot], widths: &mut [i32]) {
    let mut has_command = false;
    let mut pending = None;
    for (i, slot) in slots.iter().enumerate() {
        match slot.kind {
            Kind::Separator => {
                widths[i] = 0;
                if has_command && pending.is_none() {
                    pending = Some(i);
                }
            }
            Kind::Command(_) if widths[i] > 0 => {
                if let Some(j) = pending.take() {
                    widths[j] = slots[j].full;
                }
                has_command = true;
            }
            _ => {}
        }
    }
}

/// `overflow` names the immovable More command and the eviction order, least
/// important first. Other toolbar instances omit it and retain label-only
/// compaction. At very small client sizes More is the last surviving target.
pub(super) fn solve(
    slots: &[Slot],
    available: i32,
    gap: i32,
    overflow: Option<(u16, &[u16])>,
) -> Plan {
    let mut widths: Vec<_> = slots.iter().map(|s| s.full).collect();
    let groups: Vec<_> = slots.iter().map(|s| s.group).collect();
    let total = |w: &[i32]| edges(w, &groups, gap).1;
    let need = total(&widths);
    if available > 0 {
        if need > available {
            for (w, s) in widths.iter_mut().zip(slots) {
                *w = s.compact;
            }
        }
        let mut over = total(&widths) - available;
        for (w, s) in widths.iter_mut().zip(slots).rev() {
            if over <= 0 {
                break;
            }
            over -= *w - s.bare;
            *w = s.bare;
        }
        if let Some((more, evict)) = overflow {
            // A separator is not an item and must never keep a command out
            // because all the neighbours in its group have disappeared.
            if total(&widths) > available {
                prune_separators(slots, &mut widths);
            }
            // Defensively cover a future command omitted from the explicit
            // priorities; it is still reachable from More, not clipped.
            let all = evict.iter().copied().chain(slots.iter().rev().filter_map(|s| {
                if let Kind::Command(cmd) = s.kind {
                    Some(cmd)
                } else {
                    None
                }
            }));
            for cmd in all.filter(|&cmd| cmd != more) {
                if total(&widths) <= available {
                    break;
                }
                if let Some(i) = slots.iter().position(|s| s.kind == Kind::Command(cmd))
                    && widths[i] > 0
                {
                    widths[i] = 0;
                    prune_separators(slots, &mut widths);
                }
            }
            if total(&widths) > available
                && let Some(i) = slots.iter().position(|s| s.kind == Kind::Command(more))
            {
                // Only More remains. A sub-button-width transient client
                // still offers a bounded target; real min-size is much wider.
                widths[i] = widths[i].min(available);
            }
        }
        if let Some(i) = slots.iter().position(|s| s.kind == Kind::Spacer) {
            widths[i] = (available - total(&widths)).max(0);
            // A spacer entering between groups can create an additional gap.
            // Take it from the flexible spacer, never the actual buttons.
            widths[i] = (widths[i] - (total(&widths) - available).max(0)).max(0);
        }
    } else if overflow.is_some() {
        // A command bar with no client width has no actionable rectangles.
        // Its natural width remains available for the parent layout.
        widths.fill(0);
    }
    let (lefts, _) = edges(&widths, &groups, gap);
    Plan {
        lefts,
        widths,
        need,
    }
}

#[cfg(test)]
#[path = "toolbar_layout_tests.rs"]
mod tests;

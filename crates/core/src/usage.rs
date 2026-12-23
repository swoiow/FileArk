//! Disk usage below a folder: a compact tree of sizes, the walk that fills it, the squarified treemap layout of one
//! level and the arrow-key order between its rectangles. No window code.
//!
//! What is counted: every file's logical size (the size Explorer shows, not the space it takes on the disk), once per
//! name. A file with several hard links counts once per link: telling them apart needs each file opened. A cloud file
//! that is not on this device counts as its logical size and is never opened, so nothing is downloaded. The walk
//! never goes through a junction, a symbolic link or a mount point (any name-surrogate reparse point), so nothing is
//! counted twice and nothing outside the folder is counted; cloud folders (also reparse points) are walked.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{ERROR_NO_MORE_FILES, HANDLE};
use windows::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_DIRECTORY,
    FILE_ATTRIBUTE_REPARSE_POINT,
    FIND_FIRST_EX_LARGE_FETCH,
    FindClose,
    FindExInfoBasic,
    FindExSearchNameMatch,
    FindFirstFileExW,
    FindNextFileW,
    WIN32_FIND_DATAW,
};
use windows::core::HSTRING;

/// No node: the end of a sibling chain, the root's parent.
pub const NONE: u32 = u32::MAX;

/// 32 bytes, plus the name's UTF-8 bytes in `Tree::names`.
#[derive(Clone, Copy, Debug)]
pub struct Node {
    /// Bytes: a file's own size, a folder's sum of everything below it.
    pub size: u64,
    /// Files and folders below a folder; 0 for a file.
    pub items: u32,
    pub parent: u32,
    first: u32,
    next: u32,
    name: u32,
    name_len: u16,
    pub dir: bool,
}

/// The scanned tree; node 0 is the folder scanned. Nodes are only appended (a removed one is unlinked, not freed), so
/// a node id stays valid for the tree's life.
pub struct Tree {
    nodes: Vec<Node>,
    names: String,
}

impl Tree {
    pub fn new(root_name: &str) -> Tree {
        let mut t = Tree {
            nodes: Vec::new(),
            names: String::new(),
        };
        t.push(NONE, root_name, 0, true);
        t
    }

    pub fn len(&self) -> usize {
        self.nodes.len()
    }

    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }

    pub fn node(&self, id: u32) -> &Node {
        &self.nodes[id as usize]
    }

    pub fn get(&self, id: u32) -> Option<&Node> {
        self.nodes.get(id as usize)
    }

    pub fn name(&self, id: u32) -> &str {
        let n = &self.nodes[id as usize];
        &self.names[n.name as usize..n.name as usize + n.name_len as usize]
    }

    /// Bytes the tree holds: the nodes and the names.
    pub fn bytes(&self) -> usize {
        self.nodes.capacity() * std::mem::size_of::<Node>() + self.names.capacity()
    }

    fn push(&mut self, parent: u32, name: &str, size: u64, dir: bool) -> u32 {
        // A name never exceeds 255 UTF-16 units (765 UTF-8 bytes); cut at a char boundary all the same.
        let mut len = name.len().min(u16::MAX as usize);
        while !name.is_char_boundary(len) {
            len -= 1;
        }
        let id = self.nodes.len() as u32;
        self.nodes.push(Node {
            size,
            items: 0,
            parent,
            first: NONE,
            next: NONE,
            name: self.names.len() as u32,
            name_len: len as u16,
            dir,
        });
        self.names.push_str(&name[..len]);
        id
    }

    /// Adds a child of `parent` and counts its size and itself in every folder above it.
    pub fn add(&mut self, parent: u32, name: &str, size: u64, dir: bool) -> u32 {
        let id = self.push(parent, name, size, dir);
        self.nodes[id as usize].next =
            std::mem::replace(&mut self.nodes[parent as usize].first, id);
        self.grow(parent, size as i128, 1);
        id
    }

    fn grow(&mut self, mut at: u32, bytes: i128, items: i64) {
        while at != NONE {
            let n = &mut self.nodes[at as usize];
            n.size = (n.size as i128 + bytes).max(0) as u64;
            n.items = (n.items as i64 + items).max(0) as u32;
            at = n.parent;
        }
    }

    /// Unlinks `id` and what is below it, and takes it out of every folder's size and count above it (after a delete).
    pub fn remove(&mut self, id: u32) {
        let Some(&n) = self.nodes.get(id as usize) else {
            return;
        };
        if n.parent == NONE {
            return;
        }
        let p = n.parent;
        if self.nodes[p as usize].first == id {
            self.nodes[p as usize].first = n.next;
        } else {
            let mut c = self.nodes[p as usize].first;
            while c != NONE {
                if self.nodes[c as usize].next == id {
                    self.nodes[c as usize].next = n.next;
                    break;
                }
                c = self.nodes[c as usize].next;
            }
        }
        self.nodes[id as usize].parent = NONE;
        self.grow(p, -(n.size as i128), -(n.items as i64 + 1));
    }

    pub fn children(&self, id: u32) -> impl Iterator<Item = u32> + '_ {
        let mut c = self.nodes.get(id as usize).map_or(NONE, |n| n.first);
        std::iter::from_fn(move || {
            let this = c;
            (this != NONE).then(|| {
                c = self.nodes[this as usize].next;
                this
            })
        })
    }

    /// `id`'s children, largest first; equal sizes by name, so the order is the same every time.
    pub fn by_size(&self, id: u32) -> Vec<u32> {
        let mut v: Vec<u32> = self.children(id).collect();
        v.sort_by(|&a, &b| {
            self.node(b)
                .size
                .cmp(&self.node(a).size)
                .then_with(|| self.name(a).cmp(self.name(b)))
        });
        v
    }

    /// The nodes from the root down to `id`; empty for a removed node.
    pub fn chain(&self, id: u32) -> Vec<u32> {
        let mut v = Vec::new();
        let mut at = id;
        while at != NONE && (at as usize) < self.nodes.len() {
            v.push(at);
            if at == 0 {
                v.reverse();
                return v;
            }
            at = self.nodes[at as usize].parent;
        }
        Vec::new()
    }

    /// `id`'s path, the scanned folder's path `root` first.
    pub fn path(&self, root: &Path, id: u32) -> PathBuf {
        let mut p = root.to_path_buf();
        for &n in self.chain(id).iter().skip(1) {
            p.push(self.name(n));
        }
        p
    }

    /// The child of `parent` named `name` (case-insensitive, as the file system is).
    pub fn child_named(&self, parent: u32, name: &str) -> Option<u32> {
        let want = name.to_lowercase();
        self.children(parent).find(|&c| self.name(c).to_lowercase() == want)
    }
}

// ---- the walk -------------------------------------------------------------------------------------

/// One entry the walk found: a child of node `parent` (numbered as `Tree::add` numbers them, in the order found).
#[derive(Debug, PartialEq)]
pub struct Found {
    pub parent: u32,
    pub name: String,
    pub size: u64,
    pub dir: bool,
}

/// At most this long between two batches, so the map grows a few times a second.
const BATCH_TIME: Duration = Duration::from_millis(250);
/// At most this many entries in one batch, so applying one stays short on the window's thread.
const BATCH_NODES: usize = 1024;
/// Admission estimates (not a process RSS guarantee): retained tree nodes and
/// names, plus a separate budget for not-yet-visited directory paths.
const TREE_BYTES: usize = 128 << 20;
const FRONTIER_BYTES: usize = 32 << 20;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ScanOutcome {
    pub skipped: u32,
    /// The scan could not admit another node/path; all published IDs remain valid.
    pub limited: bool,
}

fn path_bytes(path: &Path) -> usize {
    path.as_os_str().as_encoded_bytes().len().saturating_mul(2).saturating_add(64)
}

/// Conservative retained capacity estimate (including Vec/String growth),
/// shared by the per-scan budget and the application's multi-tab admission.
pub fn tree_metadata_cost(name: &str) -> usize {
    std::mem::size_of::<Node>().saturating_add(name.len()).saturating_mul(2)
}

struct ScanBudget {
    tree: usize,
    frontier: usize,
    tree_limit: usize,
    frontier_limit: usize,
}

impl ScanBudget {
    fn admit(&mut self, name: &str, directory: Option<&Path>) -> bool {
        let tree = tree_metadata_cost(name);
        let frontier = directory.map_or(0, path_bytes);
        if tree > self.tree_limit.saturating_sub(self.tree)
            || frontier > self.frontier_limit.saturating_sub(self.frontier)
        {
            return false;
        }
        self.tree += tree;
        self.frontier += frontier;
        true
    }

    fn visited(&mut self, path: &Path) {
        self.frontier = self.frontier.saturating_sub(path_bytes(path));
    }
}

// Always release the enumeration handle, including cancellation and budget stop.
struct FindHandle(HANDLE);
impl Drop for FindHandle {
    fn drop(&mut self) {
        let _ = unsafe { FindClose(self.0) };
    }
}

/// `\\?\` form of `p`, so paths past MAX_PATH (deep build folders) are read too.
fn long(p: &Path) -> PathBuf {
    let s = p.as_os_str().to_string_lossy();
    if s.starts_with(r"\\?\") {
        p.to_path_buf()
    } else if let Some(unc) = s.strip_prefix(r"\\") {
        PathBuf::from(format!(r"\\?\UNC\{unc}"))
    } else {
        PathBuf::from(format!(r"\\?\{s}"))
    }
}

/// A junction, symbolic link, mount point or any other reparse point that names another place.
fn is_link(fd: &WIN32_FIND_DATAW) -> bool {
    // IsReparseTagNameSurrogate: bit 29 of the tag, which FindFirstFile leaves in dwReserved0.
    fd.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0 && fd.dwReserved0 & 0x2000_0000 != 0
}

/// Walks breadth-first; sink receives bounded batches and unreadable-folder count.
/// None means caller retired the scan. A returned outcome explicitly describes
/// skipped directories and admission truncation, even when no rows were found.
pub fn scan(
    root: &Path,
    cancelled: &dyn Fn() -> bool,
    sink: &mut dyn FnMut(Vec<Found>, u32) -> bool,
) -> Option<ScanOutcome> {
    scan_bounded(root, cancelled, sink, TREE_BYTES, FRONTIER_BYTES)
}

fn scan_bounded(
    root: &Path,
    cancelled: &dyn Fn() -> bool,
    sink: &mut dyn FnMut(Vec<Found>, u32) -> bool,
    tree_limit: usize,
    frontier_limit: usize,
) -> Option<ScanOutcome> {
    let root = long(root);
    let mut budget = ScanBudget {
        tree: tree_metadata_cost(""),
        frontier: path_bytes(&root),
        tree_limit,
        frontier_limit,
    };
    let mut queue: VecDeque<(u32, PathBuf)> = VecDeque::from([(0, root)]);
    let mut next = 1u32;
    let mut outcome = ScanOutcome::default();
    let mut batch = Vec::new();
    let mut since = Instant::now();
    'walk: while let Some((id, dir)) = queue.pop_front() {
        budget.visited(&dir);
        if cancelled() {
            return None;
        }
        let pattern = HSTRING::from(dir.join("*").as_os_str());
        let mut fd = WIN32_FIND_DATAW::default();
        let found = unsafe {
            FindFirstFileExW(
                &pattern,
                FindExInfoBasic,
                &mut fd as *mut _ as *mut _,
                FindExSearchNameMatch,
                None,
                FIND_FIRST_EX_LARGE_FETCH,
            )
        };
        let Ok(h) = found else {
            outcome.skipped = outcome.skipped.saturating_add(1);
            continue;
        };
        let h = FindHandle(h);
        loop {
            if cancelled() {
                return None;
            }
            let len = fd.cFileName.iter().position(|&c| c == 0).unwrap_or(fd.cFileName.len());
            let name = String::from_utf16_lossy(&fd.cFileName[..len]);
            if name != "." && name != ".." && !is_link(&fd) {
                let is_dir = fd.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY.0 != 0;
                let size = if is_dir {
                    0
                } else {
                    ((fd.nFileSizeHigh as u64) << 32) | fd.nFileSizeLow as u64
                };
                let child = is_dir.then(|| dir.join(&name));
                // Unlike dropping arbitrary rows, stopping here preserves every
                // parent/child ID relationship already emitted to the receiver.
                if next == NONE || !budget.admit(&name, child.as_deref()) {
                    outcome.limited = true;
                    break 'walk;
                }
                if let Some(child) = child {
                    queue.push_back((next, child));
                }
                batch.push(Found {
                    parent: id,
                    name,
                    size,
                    dir: is_dir,
                });
                next += 1;
            }
            if batch.len() >= BATCH_NODES || since.elapsed() >= BATCH_TIME {
                if !sink(std::mem::take(&mut batch), outcome.skipped) {
                    return None;
                }
                since = Instant::now();
            }
            if cancelled() {
                return None;
            }
            if let Err(error) = unsafe { FindNextFileW(h.0, &mut fd) } {
                if error.code() != ERROR_NO_MORE_FILES.to_hresult() {
                    outcome.skipped = outcome.skipped.saturating_add(1);
                }
                break;
            }
        }
    }
    if cancelled() || !sink(batch, outcome.skipped) {
        return None;
    }
    Some(outcome)
}

// ---- the layout -----------------------------------------------------------------------------------

/// A rectangle by its edges. Neighbours share an edge value exactly, so rounding the edges to pixels leaves no gap
/// and no overlap.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    pub l: f64,
    pub t: f64,
    pub r: f64,
    pub b: f64,
}

impl Rect {
    pub fn w(&self) -> f64 {
        self.r - self.l
    }
    pub fn h(&self) -> f64 {
        self.b - self.t
    }
    pub fn area(&self) -> f64 {
        self.w().max(0.0) * self.h().max(0.0)
    }
    fn center(&self) -> (f64, f64) {
        ((self.l + self.r) / 2.0, (self.t + self.b) / 2.0)
    }
}

/// Worst aspect ratio of a row of areas summing to `sum` (largest `max`, smallest `min`) laid along a side `side`.
fn worst(sum: f64, min: f64, max: f64, side: f64) -> f64 {
    let (s2, w2) = (sum * sum, side * side);
    (w2 * max / s2).max(s2 / (w2 * min))
}

/// Squarified treemap (Bruls, Huizing, van Wijk): one rectangle per size, areas in proportion, tiling `area` with
/// no overlap. Give the sizes largest first for the squarest result. A zero size gets an empty rectangle at `area`'s
/// top left, and so does every size when they sum to zero.
pub fn squarify(sizes: &[u64], area: Rect) -> Vec<Rect> {
    let empty = Rect {
        l: area.l,
        t: area.t,
        r: area.l,
        b: area.t,
    };
    let mut out = vec![empty; sizes.len()];
    let live: Vec<usize> = (0..sizes.len()).filter(|&i| sizes[i] > 0).collect();
    let total: f64 = live.iter().map(|&i| sizes[i] as f64).sum();
    if total <= 0.0 || area.area() <= 0.0 {
        return out;
    }
    let scale = area.area() / total;
    let a = |i: usize| sizes[live[i]] as f64 * scale;
    let mut free = area;
    let mut start = 0;
    let mut left = area.area();
    while start < live.len() {
        let side = free.w().min(free.h());
        let (mut end, mut sum) = (start + 1, a(start));
        let (mut lo, mut hi) = (sum, sum);
        let mut best = worst(sum, lo, hi, side);
        while end < live.len() {
            let x = a(end);
            let w = worst(sum + x, lo.min(x), hi.max(x), side);
            if w > best {
                break;
            }
            (sum, lo, hi, best) = (sum + x, lo.min(x), hi.max(x), w);
            end += 1;
        }
        let last = end == live.len();
        // The row's share of what is left: the last row takes all of it, so nothing drifts.
        let frac = if last { 1.0 } else { (sum / left).min(1.0) };
        let mut run = 0.0;
        if free.w() >= free.h() {
            let x1 = if last {
                free.r
            } else {
                free.l + free.w() * frac
            };
            let mut y = free.t;
            for k in start..end {
                run += a(k);
                let y1 = if k + 1 == end {
                    free.b
                } else {
                    free.t + free.h() * (run / sum)
                };
                out[live[k]] = Rect {
                    l: free.l,
                    t: y,
                    r: x1,
                    b: y1,
                };
                y = y1;
            }
            free.l = x1;
        } else {
            let y1 = if last {
                free.b
            } else {
                free.t + free.h() * frac
            };
            let mut x = free.l;
            for k in start..end {
                run += a(k);
                let x1 = if k + 1 == end {
                    free.r
                } else {
                    free.l + free.w() * (run / sum)
                };
                out[live[k]] = Rect {
                    l: x,
                    t: free.t,
                    r: x1,
                    b: y1,
                };
                x = x1;
            }
            free.t = y1;
        }
        left -= sum;
        start = end;
    }
    out
}

/// One rectangle of the map.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Cell {
    /// The node it stands for; NONE for the "smaller items" rest of its parent.
    pub node: u32,
    /// The parent node (for the rest: whose smaller items).
    pub parent: u32,
    pub rect: Rect,
    /// 0 for the level shown, 1 for what shows inside its folders, ...
    pub depth: u8,
    /// For the rest: how many items and bytes it holds.
    pub rest: (u32, u64),
}

/// How the map nests.
#[derive(Clone, Copy, Debug)]
pub struct Nest {
    /// Levels shown inside the level's folders.
    pub depth: u8,
    /// A folder shows what is inside it only when its rectangle is at least this wide and high.
    pub min_inside: f64,
    /// A rectangle smaller than this area joins its parent's "smaller items".
    pub min_area: f64,
    /// Inside a folder: room left for its label at the top, and the margin on the other sides.
    pub header: f64,
    pub pad: f64,
    /// At most this many rectangles per folder before the rest are "smaller items".
    pub max_items: usize,
}

/// The map of `root`'s children inside `area`, their own children inside the big folders, `nest.depth` levels deep.
/// Parents come before what is inside them.
pub fn layout(tree: &Tree, root: u32, area: Rect, nest: &Nest) -> Vec<Cell> {
    let mut out = Vec::new();
    level(tree, root, area, nest, 0, &mut out);
    out
}

fn level(tree: &Tree, parent: u32, area: Rect, nest: &Nest, depth: u8, out: &mut Vec<Cell>) {
    let kids = tree.by_size(parent);
    let total = tree.node(parent).size as f64;
    if kids.is_empty() || total <= 0.0 || area.area() <= 0.0 {
        return;
    }
    let scale = area.area() / total;
    // Largest first: the first one too small (or past the cap) starts the rest.
    let keep = kids
        .iter()
        .take(nest.max_items)
        .take_while(|&&k| tree.node(k).size as f64 * scale >= nest.min_area)
        .count();
    let mut sizes: Vec<u64> = kids[..keep].iter().map(|&k| tree.node(k).size).collect();
    let rest: Vec<u32> = kids[keep..].iter().copied().filter(|&k| tree.node(k).size > 0).collect();
    let rest_bytes: u64 = rest.iter().map(|&k| tree.node(k).size).sum();
    if rest_bytes > 0 {
        sizes.push(rest_bytes);
    }
    let rects = squarify(&sizes, area);
    for (i, r) in rects.into_iter().enumerate() {
        if r.area() <= 0.0 {
            continue;
        }
        let Some(&k) = kids[..keep].get(i) else {
            out.push(Cell {
                node: NONE,
                parent,
                rect: r,
                depth,
                rest: (rest.len() as u32, rest_bytes),
            });
            continue;
        };
        out.push(Cell {
            node: k,
            parent,
            rect: r,
            depth,
            rest: (0, 0),
        });
        if tree.node(k).dir
            && depth < nest.depth
            && r.w() >= nest.min_inside
            && r.h() >= nest.min_inside
        {
            let inner = Rect {
                l: r.l + nest.pad,
                t: r.t + nest.header,
                r: r.r - nest.pad,
                b: r.b - nest.pad,
            };
            if inner.w() > 0.0 && inner.h() > 0.0 {
                level(tree, k, inner, nest, depth + 1, out);
            }
        }
    }
}

// ---- keyboard order -------------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Dir {
    Left,
    Right,
    Up,
    Down,
}

/// The rectangle an arrow key moves to from `rects[from]`: the nearest one wholly on that side, preferring one that
/// overlaps it across the move (the one beside it, not one diagonally further on). None at the edge.
pub fn neighbour(rects: &[Rect], from: usize, dir: Dir) -> Option<usize> {
    let f = *rects.get(from)?;
    let eps = 0.5;
    let (fx, fy) = f.center();
    let mut best: Option<(bool, f64, f64, usize)> = None;
    for (i, r) in rects.iter().enumerate() {
        if i == from || r.area() <= 0.0 {
            continue;
        }
        // Gap along the move, whether it overlaps across it, and how far off the line it is.
        let (gap, overlap, off) = match dir {
            Dir::Right if r.l >= f.r - eps => (
                r.l - f.r,
                r.t < f.b - eps && r.b > f.t + eps,
                (r.center().1 - fy).abs(),
            ),
            Dir::Left if r.r <= f.l + eps => (
                f.l - r.r,
                r.t < f.b - eps && r.b > f.t + eps,
                (r.center().1 - fy).abs(),
            ),
            Dir::Down if r.t >= f.b - eps => (
                r.t - f.b,
                r.l < f.r - eps && r.r > f.l + eps,
                (r.center().0 - fx).abs(),
            ),
            Dir::Up if r.b <= f.t + eps => (
                f.t - r.b,
                r.l < f.r - eps && r.r > f.l + eps,
                (r.center().0 - fx).abs(),
            ),
            _ => continue,
        };
        let key = (!overlap, gap.max(0.0), off, i);
        if best.is_none_or(|b| (key.0, key.1, key.2) < (b.0, b.1, b.2)) {
            best = Some(key);
        }
    }
    best.map(|b| b.3)
}

#[cfg(test)]
#[path = "usage_tests.rs"]
mod tests;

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
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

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
const BATCH_NODES: usize = 20_000;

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

/// Walks the folders below `root` breadth-first (the big folders show early). `sink` gets each batch of entries and
/// the number of folders that could not be read so far; it returns false to stop. Stops too when `cancel` is set.
/// Returns the unreadable folders' count, or None when it stopped early.
pub fn scan(
    root: &Path,
    cancel: &AtomicBool,
    sink: &mut dyn FnMut(Vec<Found>, u32) -> bool,
) -> Option<u32> {
    let mut queue: VecDeque<(u32, PathBuf)> = VecDeque::from([(0, long(root))]);
    let (mut next, mut skipped) = (1u32, 0u32);
    let mut batch = Vec::new();
    let mut since = Instant::now();
    while let Some((id, dir)) = queue.pop_front() {
        if cancel.load(Ordering::Relaxed) {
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
        // Even an empty folder lists "." first, so a failure is a folder that cannot be read (access denied, gone).
        let Ok(h) = found else {
            skipped += 1;
            continue;
        };
        loop {
            let len = fd.cFileName.iter().position(|&c| c == 0).unwrap_or(fd.cFileName.len());
            let name = String::from_utf16_lossy(&fd.cFileName[..len]);
            if name != "." && name != ".." && !is_link(&fd) {
                let is_dir = fd.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY.0 != 0;
                let size = if is_dir {
                    0
                } else {
                    ((fd.nFileSizeHigh as u64) << 32) | fd.nFileSizeLow as u64
                };
                if is_dir {
                    queue.push_back((next, dir.join(&name)));
                }
                batch.push(Found {
                    parent: id,
                    name,
                    size,
                    dir: is_dir,
                });
                next = next.saturating_add(1);
            }
            if unsafe { FindNextFileW(h, &mut fd) }.is_err() {
                break;
            }
        }
        let _ = unsafe { FindClose(h) };
        if batch.len() >= BATCH_NODES || since.elapsed() >= BATCH_TIME {
            if !sink(std::mem::take(&mut batch), skipped) {
                return None;
            }
            since = Instant::now();
        }
    }
    if cancel.load(Ordering::Relaxed) || !sink(batch, skipped) {
        return None;
    }
    Some(skipped)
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
mod tests {
    use super::*;

    fn area() -> Rect {
        Rect {
            l: 0.0,
            t: 0.0,
            r: 600.0,
            b: 400.0,
        }
    }

    fn overlaps(a: &Rect, b: &Rect) -> bool {
        a.l < b.r - 1e-9 && b.l < a.r - 1e-9 && a.t < b.b - 1e-9 && b.t < a.b - 1e-9
    }

    fn inside(r: &Rect, outer: &Rect) -> bool {
        r.l >= outer.l - 1e-9
            && r.t >= outer.t - 1e-9
            && r.r <= outer.r + 1e-9
            && r.b <= outer.b + 1e-9
    }

    fn check(sizes: &[u64], a: Rect) -> Vec<Rect> {
        let rs = squarify(sizes, a);
        assert_eq!(rs.len(), sizes.len());
        let total: u64 = sizes.iter().sum();
        let sum: f64 = rs.iter().map(Rect::area).sum();
        if total > 0 {
            assert!(
                (sum - a.area()).abs() < 1e-6 * a.area(),
                "total area kept: {sum} of {}",
                a.area()
            );
        }
        for (i, r) in rs.iter().enumerate() {
            assert!(inside(r, &a), "{r:?} inside {a:?}");
            let want = if total == 0 {
                0.0
            } else {
                sizes[i] as f64 / total as f64 * a.area()
            };
            assert!(
                (r.area() - want).abs() < 1e-6 * a.area(),
                "item {i}: {} for {want}",
                r.area()
            );
            for s in &rs[i + 1..] {
                assert!(!overlaps(r, s), "{r:?} overlaps {s:?}");
            }
        }
        rs
    }

    #[test]
    fn areas_follow_sizes_and_tile_the_area() {
        check(&[6, 6, 4, 3, 2, 2, 1], area());
        check(
            &[500, 400, 300, 120, 80, 33, 10, 9, 8, 1],
            Rect {
                l: 10.0,
                t: 20.0,
                r: 211.0,
                b: 87.5,
            },
        );
        let many: Vec<u64> = (1..=300).rev().map(|i| i * i).collect();
        check(&many, area());
    }

    #[test]
    fn the_classic_example_is_square_enough() {
        // Bruls et al.'s example: no rectangle worse than 3:1 on a 6x4 area.
        for r in check(
            &[6, 6, 4, 3, 2, 2, 1],
            Rect {
                l: 0.0,
                t: 0.0,
                r: 6.0,
                b: 4.0,
            },
        ) {
            assert!(r.w().max(r.h()) / r.w().min(r.h()) <= 3.0 + 1e-9, "{r:?}");
        }
    }

    #[test]
    fn equal_sizes_lay_out_the_same_every_time() {
        let a = check(&[5; 9], area());
        assert_eq!(a, squarify(&[5; 9], area()));
        for r in &a {
            assert!((r.area() - a[0].area()).abs() < 1e-6);
        }
    }

    #[test]
    fn zero_sizes_get_empty_rectangles() {
        let rs = check(&[10, 0, 5, 0], area());
        assert_eq!(rs[1].area(), 0.0);
        assert_eq!(rs[3].area(), 0.0);
        assert!(check(&[0, 0], area()).iter().all(|r| r.area() == 0.0));
        assert!(check(&[], area()).is_empty());
    }

    #[test]
    fn one_giant_item_takes_nearly_all() {
        let rs = check(&[1_000_000_000_000, 1, 1, 1], area());
        assert!(rs[0].area() > 0.999 * area().area());
        assert_eq!(check(&[42], area())[0], area());
    }

    #[test]
    fn neighbours_share_edges_exactly() {
        // Rounded at the edges, the rectangles still tile the pixels: the rounded areas add up to the whole.
        let rs = squarify(
            &[97, 64, 31, 30, 12, 9, 7, 5, 3, 2, 1],
            Rect {
                l: 0.0,
                t: 0.0,
                r: 333.0,
                b: 177.0,
            },
        );
        let px: f64 = rs
            .iter()
            .map(|r| (r.r.round() - r.l.round()) * (r.b.round() - r.t.round()))
            .sum();
        assert_eq!(px, 333.0 * 177.0);
    }

    fn sample() -> Tree {
        let mut t = Tree::new("root");
        let a = t.add(0, "a", 0, true);
        t.add(a, "a1.bin", 600, false);
        let a2 = t.add(a, "a2", 0, true);
        t.add(a2, "deep.txt", 100, false);
        t.add(0, "b.iso", 300, false);
        t.add(0, "empty.txt", 0, false);
        t
    }

    #[test]
    fn sizes_and_counts_add_up_the_tree() {
        let t = sample();
        assert_eq!(t.node(0).size, 1000);
        assert_eq!(t.node(0).items, 6);
        let a = t.child_named(0, "A").expect("a");
        assert_eq!((t.node(a).size, t.node(a).items), (700, 3));
        assert_eq!(
            t.by_size(0).iter().map(|&i| t.name(i)).collect::<Vec<_>>(),
            ["a", "b.iso", "empty.txt"]
        );
        let deep = t.child_named(t.child_named(a, "a2").expect("a2"), "deep.txt").expect("deep");
        assert_eq!(
            t.path(Path::new(r"C:\x"), deep),
            PathBuf::from(r"C:\x\a\a2\deep.txt")
        );
        assert_eq!(t.chain(deep).len(), 4);
    }

    #[test]
    fn removing_takes_the_subtree_out_of_every_total() {
        let mut t = sample();
        let a = t.child_named(0, "a").expect("a");
        let a2 = t.child_named(a, "a2").expect("a2");
        t.remove(a2);
        assert_eq!((t.node(a).size, t.node(a).items), (600, 1));
        assert_eq!((t.node(0).size, t.node(0).items), (900, 4));
        assert!(t.child_named(a, "a2").is_none());
        assert!(t.chain(a2).is_empty(), "a removed node has no path");
        t.remove(0); // the root stays
        assert_eq!(t.node(0).size, 900);
    }

    #[test]
    fn the_layout_nests_folders_and_folds_small_items() {
        let mut t = Tree::new("root");
        let big = t.add(0, "big", 0, true);
        for i in 0..4 {
            t.add(big, &format!("f{i}"), 1000, false);
        }
        t.add(0, "mid", 2000, false);
        for i in 0..50 {
            t.add(0, &format!("tiny{i}"), 1, false);
        }
        let nest = Nest {
            depth: 1,
            min_inside: 40.0,
            min_area: 100.0,
            header: 20.0,
            pad: 2.0,
            max_items: 1000,
        };
        let cells = layout(&t, 0, area(), &nest);
        let top: Vec<&Cell> = cells.iter().filter(|c| c.depth == 0).collect();
        assert_eq!(top.len(), 3, "big, mid and the rest of the tiny files");
        let rest = top.iter().find(|c| c.node == NONE).expect("rest");
        assert_eq!(rest.rest, (50, 50));
        let sum: f64 = top.iter().map(|c| c.rect.area()).sum();
        assert!((sum - area().area()).abs() < 1e-6);
        let big_cell = top.iter().find(|c| c.node == big).expect("big");
        let inner: Vec<&Cell> = cells.iter().filter(|c| c.depth == 1).collect();
        assert_eq!(inner.len(), 4);
        assert!(inner.iter().all(|c| c.parent == big && inside(&c.rect, &big_cell.rect)));
        let at = |n: u32| cells.iter().position(|c| c.node == n);
        assert!(
            at(big) < inner.first().and_then(|c| at(c.node)),
            "parents come first"
        );
    }

    fn reach_all(rects: &[Rect], from: usize) -> bool {
        let mut seen = vec![false; rects.len()];
        let mut todo = vec![from];
        while let Some(i) = todo.pop() {
            if std::mem::replace(&mut seen[i], true) {
                continue;
            }
            todo.extend(
                [Dir::Left, Dir::Right, Dir::Up, Dir::Down]
                    .iter()
                    .filter_map(|&d| neighbour(rects, i, d)),
            );
        }
        seen.iter().all(|&s| s)
    }

    #[test]
    fn arrows_move_to_the_rectangle_beside() {
        // a | b        (b spans to x=120)
        // c | d | e
        let r = |l, t, rr, b| Rect { l, t, r: rr, b };
        let rects = [
            r(0.0, 0.0, 50.0, 50.0),
            r(50.0, 0.0, 120.0, 50.0),
            r(0.0, 50.0, 50.0, 100.0),
            r(50.0, 50.0, 100.0, 100.0),
            r(100.0, 50.0, 120.0, 100.0),
        ];
        assert_eq!(neighbour(&rects, 0, Dir::Right), Some(1));
        assert_eq!(neighbour(&rects, 0, Dir::Down), Some(2));
        assert_eq!(neighbour(&rects, 0, Dir::Left), None);
        assert_eq!(neighbour(&rects, 0, Dir::Up), None);
        assert_eq!(neighbour(&rects, 3, Dir::Right), Some(4));
        assert_eq!(neighbour(&rects, 4, Dir::Up), Some(1));
        assert_eq!(
            neighbour(&rects, 1, Dir::Down),
            Some(3),
            "the one more in line"
        );
        assert_eq!(neighbour(&rects, 2, Dir::Right), Some(3));
        assert!((0..rects.len()).all(|i| reach_all(&rects, i)));
    }

    #[test]
    fn arrows_reach_every_rectangle_of_a_real_map() {
        let mut sizes: Vec<u64> = (1..=40).map(|i| i * 37 % 101 + 1).collect();
        sizes.sort_by(|a, b| b.cmp(a));
        let rects = squarify(&sizes, area());
        assert!(reach_all(&rects, 0));
    }

    #[test]
    fn the_walk_counts_files_skips_links_and_numbers_like_the_tree() {
        let dir = std::env::temp_dir().join(format!("rexplorer-usage-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("sub").join("deeper")).expect("dirs");
        std::fs::write(dir.join("a.bin"), vec![0u8; 3000]).expect("a");
        std::fs::write(dir.join("sub").join("b.bin"), vec![0u8; 500]).expect("b");
        std::fs::write(dir.join("sub").join("deeper").join("c.bin"), vec![0u8; 25]).expect("c");
        // A junction back to the folder itself: followed, it would count everything again, and again.
        let made = std::process::Command::new("cmd")
            .args(["/c", "mklink", "/J"])
            .arg(dir.join("loop"))
            .arg(&dir)
            .output()
            .is_ok_and(|o| o.status.success());
        let mut tree = Tree::new("root");
        let cancel = AtomicBool::new(false);
        let skipped = scan(&dir, &cancel, &mut |batch, _| {
            for f in batch {
                tree.add(f.parent, &f.name, f.size, f.dir);
            }
            true
        });
        assert_eq!(skipped, Some(0));
        assert_eq!(tree.node(0).size, 3525);
        assert_eq!(tree.node(0).items, 5, "a.bin, sub, b.bin, deeper, c.bin");
        assert!(made, "mklink /J made the junction");
        assert!(
            tree.child_named(0, "loop").is_none(),
            "the junction is not walked"
        );
        let sub = tree.child_named(0, "sub").expect("sub");
        assert_eq!(tree.node(sub).size, 525);
        assert_eq!(
            tree.node(tree.child_named(sub, "deeper").expect("deeper")).size,
            25
        );
        cancel.store(true, Ordering::Relaxed);
        assert_eq!(
            scan(&dir, &cancel, &mut |_, _| true),
            None,
            "a cancelled walk stops"
        );
        let _ = std::process::Command::new("cmd")
            .args(["/c", "rmdir"])
            .arg(dir.join("loop"))
            .output();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_unreadable_folder_is_counted_as_skipped() {
        let cancel = AtomicBool::new(false);
        let missing =
            std::env::temp_dir().join(format!("rexplorer-usage-missing-{}", std::process::id()));
        assert_eq!(scan(&missing, &cancel, &mut |_, _| true), Some(1));
    }

    #[test]
    fn a_node_is_compact() {
        assert_eq!(std::mem::size_of::<Node>(), 32);
    }

    #[test]
    fn long_paths_get_the_long_prefix() {
        assert_eq!(long(Path::new(r"C:\a")), PathBuf::from(r"\\?\C:\a"));
        assert_eq!(
            long(Path::new(r"\\srv\share\x")),
            PathBuf::from(r"\\?\UNC\srv\share\x")
        );
        assert_eq!(long(Path::new(r"\\?\C:\a")), PathBuf::from(r"\\?\C:\a"));
    }
}

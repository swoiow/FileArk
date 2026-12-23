//! Thumbnails and large icons via `IShellItemImageFactory`, plus a small LRU bitmap cache.
//!
//! All bitmaps are 32-bit DIBs; `ImageList_Add` accepts them as-is. `GetImage` returns straight alpha (edge pixels
//! carry color above their alpha), so anything drawn with `AlphaBlend` goes through `premultiply` first.
use std::collections::HashMap;
use std::ffi::c_void;
use std::mem::size_of;

use windows::Win32::Foundation::SIZE;
use windows::Win32::Graphics::Gdi::{BITMAP, DeleteObject, GetObjectW, HBITMAP};
use windows::Win32::UI::Shell::{
    IShellItemImageFactory,
    SHCreateItemFromIDList,
    SIIGBF,
    SIIGBF_BIGGERSIZEOK,
    SIIGBF_ICONONLY,
    SIIGBF_RESIZETOFIT,
};
use windows::core::Result;

use crate::com::Pidl;

/// Renders `abs` at `size` x `size`; the caller owns the returned 32-bit straight-alpha DIB.
pub fn image(abs: &Pidl, size: i32, flags: SIIGBF) -> Result<HBITMAP> {
    let factory: IShellItemImageFactory = unsafe { SHCreateItemFromIDList(abs.as_ptr())? };
    unsafe { factory.GetImage(SIZE { cx: size, cy: size }, flags) }
}

/// Content thumbnail (falls back to the icon when the item has none). An item the shell would show as the
/// blank page gets its opening app's icon (`icons::app_icon_bitmap`), larger than `size`: callers fit it.
pub fn thumbnail(abs: &Pidl, size: i32) -> Result<HBITMAP> {
    if let Some(b) = crate::icons::app_icon_bitmap(abs, size) {
        return Ok(b);
    }
    image(abs, size, SIIGBF_RESIZETOFIT | SIIGBF_BIGGERSIZEOK)
}

/// The item's icon only, never a content thumbnail; the opening app's icon in place of the blank page.
pub fn icon(abs: &Pidl, size: i32) -> Result<HBITMAP> {
    if let Some(b) = crate::icons::app_icon_bitmap(abs, size) {
        return Ok(b);
    }
    image(abs, size, SIIGBF_ICONONLY | SIIGBF_RESIZETOFIT)
}

/// Converts a 32-bit DIB section in place to premultiplied alpha, as `AlphaBlend` with `AC_SRC_ALPHA` expects.
/// Straight-alpha edge pixels would otherwise add their full color and halo the image.
pub fn premultiply(bmp: HBITMAP) {
    let mut bm = BITMAP::default();
    let n = unsafe {
        GetObjectW(
            bmp.into(),
            size_of::<BITMAP>() as i32,
            Some(&mut bm as *mut _ as *mut c_void),
        )
    };
    if n == 0 || bm.bmBitsPixel != 32 || bm.bmBits.is_null() {
        return;
    }
    let count = (bm.bmWidthBytes / 4 * bm.bmHeight.abs()) as usize;
    let px = unsafe { std::slice::from_raw_parts_mut(bm.bmBits as *mut [u8; 4], count) };
    for p in px {
        let a = p[3] as u32;
        if a < 255 {
            for c in &mut p[..3] {
                *c = ((*c as u32 * a + 127) / 255) as u8;
            }
        }
    }
}

/// Accounted pixel budget across both panes, including pending render results.
/// This is an application admission estimate, not an OS working-set limit:
/// shell providers, native image-list backing overhead and Details icons are separate.
pub const IMAGE_BUDGET_BYTES: u64 = 128 << 20;
/// Reserve a separate share for pending requests, active renders and mailbox bitmaps.
/// Old generations still consume these reservations until their work is discarded.
pub const IMAGE_WORK_BYTES: u64 = 16 << 20;
/// The preview cache (including displayed Arc owners) and active preview
/// renders have their own slices of the same process-wide pixel budget.
pub const PREVIEW_RETENTION_BYTES: u64 = 16 << 20;
pub const PREVIEW_WORK_BYTES: u64 = 8 << 20;
pub const IMAGE_RETENTION_BYTES: u64 =
    IMAGE_BUDGET_BYTES - IMAGE_WORK_BYTES - PREVIEW_RETENTION_BYTES - PREVIEW_WORK_BYTES;

/// Largest preview edge whose fitted bitmap plus a transient copy fit the
/// preview work slice (physical pixels, independent of DPI).
pub fn preview_edge(size: i32) -> i32 {
    let max = (PREVIEW_WORK_BYTES / 8).isqrt() as i32;
    size.clamp(1, max)
}
/// Count guards limit native list/GDI handles and LRU scan cost even at small sizes.
const MAX_LIST_SLOTS: usize = 1500;
const MAX_CACHE_ENTRIES: usize = 512;

/// Bytes one square 32bpp image of `size` physical pixels occupies.
/// Saturating: a hostile size must not wrap the budget arithmetic.
pub fn image_bytes(size: i32) -> u64 {
    let side = u64::try_from(size).unwrap_or(0);
    side.saturating_mul(side).saturating_mul(4)
}

/// One active pane's share of the process budget. Hidden panes get no
/// quota (their images are released, not budgeted); `active_panes` counts
/// only panes currently showing an icon view.
pub fn pane_quota(total_bytes: u64, active_panes: usize) -> u64 {
    total_bytes / u64::try_from(active_panes.max(1)).unwrap_or(1)
}

/// Native image-list slots, including its placeholder: three quarters of the
/// quota is list pixels, one quarter the bitmap cache. No count floor —
/// the old 64-image minimum silently broke the byte budget at high DPI
/// (64 x 768 px is 144 MiB of list alone); at large sizes the count falls
/// with the budget instead. Zero means one image does not fit the quota:
/// the row degrades to its placeholder/icon, never over budget.
pub fn slot_cap(quota_bytes: u64, size: i32) -> usize {
    let per = image_bytes(size);
    if per == 0 {
        return 0;
    }
    usize::try_from(quota_bytes.saturating_mul(3) / 4 / per)
        .unwrap_or(usize::MAX)
        .min(MAX_LIST_SLOTS)
}

/// Bitmap-cache bytes a pane quota admits (the remaining quarter).
pub fn cache_cap_bytes(quota_bytes: u64) -> u64 {
    quota_bytes / 4
}

/// Admission, decided before a request is queued: `admitted` slots (landed
/// plus in flight) must stay under the cap, so over-budget work is never
/// rendered and then discovered. A rejected admission reserves nothing.
pub fn admit(quota_bytes: u64, size: i32, admitted: usize) -> bool {
    admitted < slot_cap(quota_bytes, size).saturating_sub(1)
}

/// Fixed counters for the diag snapshot: what the cache holds now, its
/// high-water mark, and how it got there. Counts only, no paths.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CacheStats {
    pub current_bytes: u64,
    pub peak_bytes: u64,
    pub hits: u64,
    pub misses: u64,
    pub evictions: u64,
}

/// LRU cache that owns its bitmaps and deletes them on eviction, `clear` and drop.
/// Capacity is bytes, not entries: a 768 px bitmap is 36x a 128 px one, and
/// a count cap cannot bound either.
pub struct ImageCache {
    capacity_bytes: u64,
    bytes: u64,
    tick: u64,
    map: HashMap<String, (HBITMAP, u64, u64)>,
    stats: CacheStats,
}

impl ImageCache {
    pub fn new(capacity_bytes: u64) -> Self {
        ImageCache {
            capacity_bytes,
            bytes: 0,
            tick: 0,
            map: HashMap::new(),
            stats: CacheStats::default(),
        }
    }

    /// Returns the cached bitmap (still owned by the cache) and marks it recently used.
    pub fn get(&mut self, key: &str) -> Option<HBITMAP> {
        self.tick += 1;
        let tick = self.tick;
        match self.map.get_mut(key) {
            Some(e) => {
                e.1 = tick;
                self.stats.hits += 1;
                Some(e.0)
            }
            None => {
                self.stats.misses += 1;
                None
            }
        }
    }

    /// Takes ownership of `bmp` (`bytes` its pixel size); evicts least
    /// recently used entries until it fits. An image larger than the whole
    /// capacity is deleted and not retained — `false`, with no reservation
    /// left behind — rather than evicting everything and still overflowing.
    pub fn insert(&mut self, key: String, bmp: HBITMAP, bytes: u64) -> bool {
        if bytes > self.capacity_bytes {
            delete(bmp);
            return false;
        }
        self.tick += 1;
        if let Some((old, _, old_bytes)) = self.map.insert(key, (bmp, self.tick, bytes)) {
            delete(old);
            self.bytes = self.bytes.saturating_sub(old_bytes);
        }
        self.bytes = self.bytes.saturating_add(bytes);
        while self.bytes > self.capacity_bytes || self.map.len() > MAX_CACHE_ENTRIES {
            // shortcut: O(n) scan, fine for a few hundred entries.
            let Some(lru) = self.map.iter().min_by_key(|(_, e)| e.1).map(|(k, _)| k.clone()) else {
                break;
            };
            if let Some((old, _, old_bytes)) = self.map.remove(&lru) {
                delete(old);
                self.bytes = self.bytes.saturating_sub(old_bytes);
                self.stats.evictions += 1;
            }
        }
        self.stats.current_bytes = self.bytes;
        self.stats.peak_bytes = self.stats.peak_bytes.max(self.bytes);
        true
    }

    /// Resizes the capacity (a pane's quota changed), evicting down to fit.
    pub fn set_capacity(&mut self, capacity_bytes: u64) {
        self.capacity_bytes = capacity_bytes;
        while self.bytes > self.capacity_bytes || self.map.len() > MAX_CACHE_ENTRIES {
            let Some(lru) = self.map.iter().min_by_key(|(_, e)| e.1).map(|(k, _)| k.clone()) else {
                break;
            };
            if let Some((old, _, old_bytes)) = self.map.remove(&lru) {
                delete(old);
                self.bytes = self.bytes.saturating_sub(old_bytes);
                self.stats.evictions += 1;
            }
        }
        self.stats.current_bytes = self.bytes;
    }

    pub fn stats(&self) -> CacheStats {
        self.stats
    }

    pub fn len(&self) -> usize {
        self.map.len()
    }

    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }

    /// Drops (and deletes) the entries whose key `stale` picks.
    pub fn forget(&mut self, stale: impl Fn(&str) -> bool) {
        let mut freed = 0u64;
        self.map.retain(|k, (bmp, _, bytes)| {
            let keep = !stale(k);
            if !keep {
                delete(*bmp);
                freed = freed.saturating_add(*bytes);
            }
            keep
        });
        self.bytes = self.bytes.saturating_sub(freed);
        self.stats.current_bytes = self.bytes;
    }

    pub fn clear(&mut self) {
        for (_, (bmp, _, _)) in self.map.drain() {
            delete(bmp);
        }
        self.bytes = 0;
        self.stats.current_bytes = 0;
    }
}

impl Drop for ImageCache {
    fn drop(&mut self) {
        self.clear();
    }
}

fn delete(bmp: HBITMAP) {
    let _ = unsafe { DeleteObject(bmp.into()) };
}

#[cfg(test)]
#[path = "images_tests.rs"]
mod tests;

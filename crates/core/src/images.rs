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

/// LRU cache that owns its bitmaps and deletes them on eviction, `clear` and drop.
pub struct ImageCache {
    capacity: usize,
    tick: u64,
    map: HashMap<String, (HBITMAP, u64)>,
}

impl ImageCache {
    pub fn new(capacity: usize) -> Self {
        ImageCache {
            capacity,
            tick: 0,
            map: HashMap::new(),
        }
    }

    /// Returns the cached bitmap (still owned by the cache) and marks it recently used.
    pub fn get(&mut self, key: &str) -> Option<HBITMAP> {
        self.tick += 1;
        let tick = self.tick;
        self.map.get_mut(key).map(|e| {
            e.1 = tick;
            e.0
        })
    }

    /// Takes ownership of `bmp`; evicts the least recently used entry when over capacity.
    pub fn insert(&mut self, key: String, bmp: HBITMAP) {
        self.tick += 1;
        if let Some((old, _)) = self.map.insert(key, (bmp, self.tick)) {
            delete(old);
        }
        while self.map.len() > self.capacity {
            // shortcut: O(n) scan, fine for a few hundred entries.
            let Some(lru) = self.map.iter().min_by_key(|(_, e)| e.1).map(|(k, _)| k.clone()) else {
                break;
            };
            if let Some((old, _)) = self.map.remove(&lru) {
                delete(old);
            }
        }
    }

    pub fn len(&self) -> usize {
        self.map.len()
    }

    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }

    /// Drops (and deletes) the entries whose key `stale` picks.
    pub fn forget(&mut self, stale: impl Fn(&str) -> bool) {
        self.map.retain(|k, (bmp, _)| {
            let keep = !stale(k);
            if !keep {
                delete(*bmp);
            }
            keep
        });
    }

    pub fn clear(&mut self) {
        for (_, (bmp, _)) in self.map.drain() {
            delete(bmp);
        }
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

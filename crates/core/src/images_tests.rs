use std::mem::size_of;

use windows::Win32::Graphics::Gdi::{BITMAP, CreateBitmap, GetObjectW};
use windows::Win32::UI::Shell::SHParseDisplayName;
use windows::core::HSTRING;

use super::*;
use crate::com::ComInit;

fn parse(path: &std::path::Path) -> Pidl {
    let mut p = std::ptr::null_mut();
    unsafe { SHParseDisplayName(&HSTRING::from(path.as_os_str()), None, &mut p, 0, None).unwrap() };
    unsafe { Pidl::from_raw(p) }
}

fn assert_bitmap(bmp: HBITMAP) {
    assert!(!bmp.is_invalid());
    let mut b = BITMAP::default();
    let n = unsafe {
        GetObjectW(
            bmp.into(),
            size_of::<BITMAP>() as i32,
            Some(&mut b as *mut _ as *mut _),
        )
    };
    assert!(n > 0);
    assert!(b.bmWidth > 0 && b.bmHeight > 0);
    delete(bmp);
}

#[test]
fn thumbnail_of_text_file_is_a_bitmap() {
    let _c = ComInit::sta();
    let dir = std::env::temp_dir().join(format!("rexplorer-images-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("a.txt");
    std::fs::write(&file, b"abc").unwrap();
    let r = thumbnail(&parse(&file), 96);
    let _ = std::fs::remove_dir_all(&dir);
    assert_bitmap(r.unwrap());
}

#[test]
fn icon_of_folder_is_a_bitmap() {
    let _c = ComInit::sta();
    assert_bitmap(icon(&parse(&std::env::temp_dir()), 48).unwrap());
}

#[test]
fn premultiply_scales_color_by_alpha() {
    use windows::Win32::Graphics::Gdi::{
        BI_RGB,
        BITMAPINFO,
        BITMAPINFOHEADER,
        CreateDIBSection,
        DIB_RGB_COLORS,
    };
    let info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: 2,
            biHeight: -1,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut bits = std::ptr::null_mut();
    let bmp = unsafe { CreateDIBSection(None, &info, DIB_RGB_COLORS, &mut bits, None, 0).unwrap() };
    let px = unsafe { std::slice::from_raw_parts_mut(bits as *mut [u8; 4], 2) };
    px[0] = [0, 102, 102, 10];
    px[1] = [10, 20, 30, 255];
    premultiply(bmp);
    assert_eq!(
        px[0],
        [0, 4, 4, 10],
        "straight edge pixel scaled by its alpha"
    );
    assert_eq!(px[1], [10, 20, 30, 255], "opaque pixels untouched");
    delete(bmp);
}

#[test]
fn shell_icons_come_straight_and_premultiply_to_valid_pixels() {
    let _c = ComInit::sta();
    let bmp = icon(&parse(&std::env::temp_dir()), 48).unwrap();
    premultiply(bmp);
    let mut b = BITMAP::default();
    unsafe {
        GetObjectW(
            bmp.into(),
            size_of::<BITMAP>() as i32,
            Some(&mut b as *mut _ as *mut c_void),
        )
    };
    let px = unsafe {
        std::slice::from_raw_parts(
            b.bmBits as *const [u8; 4],
            (b.bmWidthBytes / 4 * b.bmHeight.abs()) as usize,
        )
    };
    assert!(
        px.iter().all(|p| p[0] <= p[3] && p[1] <= p[3] && p[2] <= p[3]),
        "no channel above alpha"
    );
    delete(bmp);
}

#[test]
fn cache_evicts_least_recently_used() {
    let _c = ComInit::sta();
    let mk = || unsafe { CreateBitmap(1, 1, 1, 32, None) };
    let mut cache = ImageCache::new(8);
    cache.insert("a".into(), mk(), 4);
    cache.insert("b".into(), mk(), 4);
    assert!(cache.get("a").is_some());
    cache.insert("c".into(), mk(), 4);
    assert_eq!(cache.len(), 2);
    assert!(cache.get("b").is_none());
    assert!(cache.get("a").is_some());
    assert!(cache.get("c").is_some());
}

#[test]
fn cache_forgets_what_it_is_told() {
    let _c = ComInit::sta();
    let mk = || unsafe { CreateBitmap(1, 1, 1, 32, None) };
    let mut cache = ImageCache::new(1024);
    for k in ["x:1:a", "y:2:a", "x:1:b"] {
        cache.insert(k.into(), mk(), 4);
    }
    cache.forget(|k| k.ends_with(":a"));
    assert_eq!(cache.len(), 1);
    assert!(cache.get("x:1:b").is_some());
}

#[test]
fn budget_caps_slots_by_bytes_at_every_size() {
    // Pending render reservations have their own share of the process budget.
    let q = pane_quota(IMAGE_RETENTION_BYTES, 1);
    assert_eq!(
        q + IMAGE_WORK_BYTES + PREVIEW_RETENTION_BYTES + PREVIEW_WORK_BYTES,
        IMAGE_BUDGET_BYTES
    );
    assert_eq!(cache_cap_bytes(q), 22 << 20);
    // 128/256/512/640/768 px: slot bytes never exceed the list share, and
    // the count falls as size grows — no 64-image floor breaking the cap.
    let mut prev = usize::MAX;
    for size in [128, 256, 512, 640, 768] {
        let cap = slot_cap(q, size);
        assert!(cap < prev, "cap falls with size at {size}");
        assert!(
            (cap as u64) * image_bytes(size) <= q * 3 / 4,
            "list bytes within quota at {size}"
        );
        prev = cap;
    }
    assert_eq!(slot_cap(q, 256), 264);
    assert_eq!(slot_cap(q, 768), 29, "not floored at 64 over budget");
    // Two active panes halve the quota; the sum stays the process total.
    let half = pane_quota(IMAGE_RETENTION_BYTES, 2);
    assert_eq!(
        half * 2 + IMAGE_WORK_BYTES + PREVIEW_RETENTION_BYTES + PREVIEW_WORK_BYTES,
        IMAGE_BUDGET_BYTES
    );
    assert_eq!(slot_cap(half, 256), 132);
    // Admission is decided up front and a rejection reserves nothing:
    // the same call keeps rejecting, the boundary slot still admits.
    assert!(admit(q, 256, 262));
    assert!(!admit(q, 256, 263));
    assert!(!admit(q, 256, 263));
    // An image larger than the whole quota admits no slots at all.
    assert_eq!(slot_cap(1 << 20, 768), 0);
    assert!(!admit(1 << 20, 768, 0));
    // Saturating arithmetic: absurd sizes do not wrap into admission.
    assert_eq!(image_bytes(i32::MAX), 18_446_744_056_529_682_436);
    assert_eq!(slot_cap(q, i32::MAX), 0);
}

#[test]
fn cache_rejects_oversized_without_residue_and_counts() {
    let _c = ComInit::sta();
    let mk = || unsafe { CreateBitmap(1, 1, 1, 32, None) };
    let mut cache = ImageCache::new(8);
    assert!(!cache.insert("big".into(), mk(), 16), "over capacity");
    assert!(cache.is_empty());
    assert_eq!(cache.stats().current_bytes, 0, "no residue");
    assert!(cache.insert("a".into(), mk(), 4));
    assert!(cache.insert("b".into(), mk(), 4));
    assert!(cache.get("a").is_some());
    assert!(cache.get("nope").is_none());
    assert!(cache.insert("c".into(), mk(), 4), "evicts LRU b");
    let st = cache.stats();
    assert_eq!(st.current_bytes, 8);
    assert_eq!(st.peak_bytes, 8);
    assert_eq!((st.hits, st.misses, st.evictions), (1, 1, 1));
    cache.set_capacity(4);
    assert_eq!(cache.stats().current_bytes, 4);
    assert_eq!(cache.len(), 1);
}

#[test]
fn small_images_are_bounded_by_count_too() {
    let _c = ComInit::sta();
    let mut cache = ImageCache::new(IMAGE_RETENTION_BYTES);
    for n in 0..513 {
        let bmp = unsafe { CreateBitmap(1, 1, 1, 32, None) };
        assert!(cache.insert(n.to_string(), bmp, 4));
    }
    assert_eq!(cache.len(), 512);
    assert!(cache.get("0").is_none());
    assert_eq!(slot_cap(IMAGE_RETENTION_BYTES, 48), 1500);
}

#[test]
fn preview_edge_respects_work_share_at_every_dpi() {
    for size in [0, 128, 512, 1024, 1536, 4096, i32::MAX] {
        let edge = preview_edge(size);
        assert!(edge > 0);
        assert!(image_bytes(edge) * 2 <= PREVIEW_WORK_BYTES);
        assert_eq!(edge, size.clamp(1, 1024));
    }
}

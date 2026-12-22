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
    let mut cache = ImageCache::new(2);
    cache.insert("a".into(), mk());
    cache.insert("b".into(), mk());
    assert!(cache.get("a").is_some());
    cache.insert("c".into(), mk());
    assert_eq!(cache.len(), 2);
    assert!(cache.get("b").is_none());
    assert!(cache.get("a").is_some());
    assert!(cache.get("c").is_some());
}

#[test]
fn cache_forgets_what_it_is_told() {
    let _c = ComInit::sta();
    let mk = || unsafe { CreateBitmap(1, 1, 1, 32, None) };
    let mut cache = ImageCache::new(8);
    for k in ["x:1:a", "y:2:a", "x:1:b"] {
        cache.insert(k.into(), mk());
    }
    cache.forget(|k| k.ends_with(":a"));
    assert_eq!(cache.len(), 1);
    assert!(cache.get("x:1:b").is_some());
}

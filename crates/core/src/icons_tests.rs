use windows::Win32::Graphics::Gdi::{BITMAP, GetObjectW};

use super::*;
use crate::com::ComInit;

fn tmp(tag: &str) -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!("rexplorer-icons-{}-{tag}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn blue(w: u32, h: u32) -> Vec<u8> {
    [255u8, 0, 0, 255].repeat((w * h) as usize)
}

#[test]
fn overlay_bitmap_draws_in_the_lower_left() {
    use windows::Win32::UI::Shell::Common::ITEMIDLIST;
    use windows::Win32::UI::Shell::SHParseDisplayName;
    let _com = ComInit::sta();
    let dir = tmp("overlay");
    std::fs::write(dir.join("t.txt"), b"x").unwrap();
    crate::item::make_shortcut(&dir.join("t.txt"), &dir.join("t.lnk"));
    let abs = |n: &str| unsafe {
        let wide = windows::core::HSTRING::from(dir.join(n).as_os_str());
        let mut p: *mut ITEMIDLIST = std::ptr::null_mut();
        SHParseDisplayName(windows::core::PCWSTR(wide.as_ptr()), None, &mut p, 0, None).unwrap();
        Pidl::from_raw(p)
    };
    let (lnk, txt) = (overlay_bitmap(&abs("t.lnk")), overlay_bitmap(&abs("t.txt")));
    let found = lnk.and_then(|b| {
        let (px, w, h) = dib_pixels(b)?;
        let hit = (h / 2..h).any(|y| (0..w / 2).any(|x| px[((y * w + x) * 4 + 3) as usize] > 0));
        unsafe {
            let _ = DeleteObject(b.into());
        }
        Some(hit)
    });
    std::fs::remove_dir_all(&dir).ok();
    assert_eq!(
        found,
        Some(true),
        "the shortcut arrow overlay (absent if the Shell Icons 29 override removed it)"
    );
    assert!(txt.is_none());
}

#[test]
fn png_round_trip_scales() {
    let _com = ComInit::sta();
    let dir = tmp("rt");
    let p = dir.join("blue.png");
    save_png(&blue(8, 8), 8, 8, &p).unwrap();
    let h = load_png(&p, 16).unwrap();
    let mut bm = BITMAP::default();
    let n = unsafe {
        GetObjectW(
            h.into(),
            size_of::<BITMAP>() as i32,
            Some(&mut bm as *mut _ as *mut _),
        )
    };
    assert!(n > 0);
    assert_eq!((bm.bmWidth, bm.bmHeight, bm.bmBitsPixel), (16, 16, 32));
    unsafe {
        let _ = DeleteObject(h.into());
    }
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn theme_maps_extensions_and_falls_back() {
    let _com = ComInit::sta();
    let dir = tmp("theme");
    for n in ["rs", "folder", "file"] {
        save_png(&blue(8, 8), 8, 8, &dir.join(format!("{n}.png"))).unwrap();
    }
    let mut t = load_theme(&dir, 16).unwrap();
    let rs = t.bitmap_for("main.rs", false).unwrap();
    assert_eq!(
        t.bitmap_for("MAIN.RS", false),
        Some(rs),
        "decoded once, case-insensitive"
    );
    let file = t.get("file");
    assert!(file.is_some());
    assert_eq!(t.bitmap_for("x.unknownext", false), file);
    assert_eq!(t.bitmap_for("noext", false), file);
    assert_eq!(t.bitmap_for("docs", true), t.get("folder"));
    assert_eq!(t.bitmap_for("v1.2", true), t.get("folder"));
    assert_eq!(
        t.bitmap_for("crate.rs", true),
        Some(rs),
        "a folder with a themed extension shows it"
    );
    assert_eq!(
        t.bitmaps.len(),
        5,
        "rs, file, folder and the missing unknownext and 2 are remembered"
    );
    assert!(load_theme(&dir.join("nope"), 16).is_err());
    drop(t);
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn forgetting_misses_finds_a_png_written_since() {
    let _com = ComInit::sta();
    let dir = tmp("forget");
    save_png(&blue(8, 8), 8, 8, &dir.join("folder.png")).unwrap();
    let mut t = load_theme(&dir, 16).unwrap();
    assert!(t.get("zzz").is_none());
    save_png(&blue(8, 8), 8, 8, &dir.join("zzz.png")).unwrap();
    assert!(t.get("zzz").is_none(), "the miss is cached");
    t.forget_missing();
    assert!(t.get("zzz").is_some());
    assert!(t.get("folder").is_some(), "loaded bitmaps are kept");
    drop(t);
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn registry_lists_txt() {
    assert!(registered_extensions().iter().any(|e| e == "txt"));
}

#[test]
fn system_icon_renders_with_alpha() {
    let _com = ComInit::sta();
    let index = system_icon_index("txt").unwrap();
    assert_ne!(Some(index), generic_index());
    let bmp = draw_system_icon(SHIL_EXTRALARGE, index).unwrap();
    straighten(bmp);
    let (px, w, h) = dib_pixels(bmp).unwrap();
    assert_eq!((w, h, px.len()), (48, 48, 48 * 48 * 4));
    let alphas = px.as_chunks::<4>().0.iter().map(|p| p[3]);
    assert!(alphas.clone().any(|a| a == 255), "no opaque pixel");
    assert!(alphas.clone().any(|a| a == 0), "no transparent pixel");
    // Straight alpha: an anti-aliased edge keeps its color above its alpha.
    assert!(
        px.as_chunks::<4>()
            .0
            .iter()
            .any(|p| 0 < p[3] && p[3] < 255 && p[..3].iter().any(|&c| c > p[3]))
    );
    assert!(!confined_to_corner(bmp, 16));
    assert!(confined_to_corner(bmp, 48));
    unsafe {
        let _ = DeleteObject(bmp.into());
    }
}

#[test]
fn app_fallback_replaces_the_blank_page_with_the_opener() {
    let _com = ComInit::sta();
    let generic = generic_index().unwrap();
    // .txt opens with Notepad on every Windows; its icon is not the blank page.
    assert_ne!(app_fallback(generic, || "notes.txt".into()), generic);
    assert_eq!(
        app_fallback(generic, || "x.rexplorer-no-such-ext".into()),
        generic
    );
    assert_eq!(app_fallback(generic, || "noext".into()), generic);
    assert_eq!(
        app_fallback(generic + 1, || panic!("name asked for an icon of its own")),
        generic + 1
    );
    assert!(app_icon_index("rexplorer-no-such-ext").is_none());
}

#[test]
fn app_icon_bitmap_only_for_blank_page_items() {
    use windows::Win32::UI::Shell::SHParseDisplayName;
    let _com = ComInit::sta();
    let dir = tmp("appicon");
    let txt = dir.join("a.txt");
    std::fs::write(&txt, "x").unwrap();
    let mut p = std::ptr::null_mut();
    unsafe { SHParseDisplayName(&HSTRING::from(txt.as_os_str()), None, &mut p, 0, None) }.unwrap();
    let abs = unsafe { Pidl::from_raw(p) };
    assert!(
        app_icon_bitmap(&abs, 96).is_none(),
        "txt has an icon of its own"
    );
    // An extension the shell leaves blank but an app opens: machine-dependent, so only checked when present.
    let blank = registered_extensions()
        .into_iter()
        .find(|e| system_icon_index(e) == generic_index() && app_icon_index(e).is_some());
    if let Some(ext) = blank {
        let f = dir.join(format!("b.{ext}"));
        std::fs::write(&f, "x").unwrap();
        let mut p = std::ptr::null_mut();
        unsafe { SHParseDisplayName(&HSTRING::from(f.as_os_str()), None, &mut p, 0, None) }
            .unwrap();
        let abs = unsafe { Pidl::from_raw(p) };
        let bmp = app_icon_bitmap(&abs, 96).expect("opener icon");
        let (px, w, _) = dib_pixels(bmp).unwrap();
        assert!(w == 48 || w == 256, "w={w}");
        assert!(
            px.as_chunks::<4>().0.iter().any(|p| p[3] == 255),
            "{ext}: no opaque pixel"
        );
        unsafe {
            let _ = DeleteObject(bmp.into());
        }
    } else {
        eprintln!(
            "no blank-page extension with an opener on this machine; bitmap path not exercised"
        );
    }
    std::fs::remove_dir_all(&dir).ok();
}

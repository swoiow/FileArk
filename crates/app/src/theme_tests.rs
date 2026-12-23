use super::*;

fn pump() {
    unsafe {
        let mut m = MSG::default();
        while PeekMessageW(&mut m, None, 0, 0, PM_REMOVE).as_bool() {
            let _ = TranslateMessage(&m);
            DispatchMessageW(&m);
        }
    }
}

fn face_of(f: HFONT) -> String {
    unsafe {
        let mut lf = LOGFONTW::default();
        let n = GetObjectW(
            f.into(),
            size_of::<LOGFONTW>() as i32,
            Some(&mut lf as *mut _ as *mut _),
        );
        assert!(n > 0, "GetObjectW failed");
        let len = lf.lfFaceName.iter().position(|&c| c == 0).unwrap_or(32);
        String::from_utf16_lossy(&lf.lfFaceName[..len])
    }
}

/// 0x0010_0000 + index: every system color distinct and recognizable.
fn fake(i: SYS_COLOR_INDEX) -> u32 {
    0x0010_0000 + i.0 as u32
}

/// A contrast theme from a white-on-black style lookup; BTNFACE, BTNTEXT and GRAYTEXT distinct. Colors are
/// R == B so the DIB (0x00RRGGBB) and COLORREF (0x00BBGGRR) orders agree.
pub(crate) fn contrast_theme(base: Theme) -> Theme {
    effective_theme(&base, true, |i| match i {
        COLOR_WINDOW | COLOR_HIGHLIGHTTEXT => 0xFFFFFF,
        COLOR_WINDOWTEXT => 0x000000,
        COLOR_HIGHLIGHT => 0xA000A0,
        COLOR_BTNFACE => 0xC0C0C0,
        COLOR_BTNTEXT => 0x101010,
        COLOR_GRAYTEXT => 0x808080,
        _ => 0x0000FF,
    })
}

/// Runs `f` on a 40x40 32-bit DIB filled 0x2060A0, then hands it the pixel reader.
fn on_dib(f: impl FnOnce(HDC, &dyn Fn(usize, usize) -> u32)) {
    unsafe {
        let dc = CreateCompatibleDC(None);
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: 40,
                biHeight: -40,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits = std::ptr::null_mut();
        let bmp = CreateDIBSection(Some(dc), &info, DIB_RGB_COLORS, &mut bits, None, 0).unwrap();
        let old = SelectObject(dc, bmp.into());
        let brush = CreateSolidBrush(COLORREF(0x2060A0));
        FillRect(
            dc,
            &RECT {
                left: 0,
                top: 0,
                right: 40,
                bottom: 40,
            },
            brush,
        );
        let px = std::slice::from_raw_parts(bits as *const u32, 1600);
        f(dc, &|x, y| {
            let _ = GdiFlush();
            px[y * 40 + x] & 0xFF_FFFF
        });
        SelectObject(dc, old);
        let _ = DeleteObject(brush.into());
        let _ = DeleteObject(bmp.into());
        let _ = DeleteDC(dc);
    }
}

#[test]
fn empty_text_draws_nothing_and_measures_zero_wide() {
    // The breadcrumb and group headers draw names that can be empty, with DT_END_ELLIPSIS (a Home start crashed).
    unsafe {
        let dc = CreateCompatibleDC(None);
        let mut r = RECT {
            left: 10,
            top: 0,
            right: 200,
            bottom: 20,
        };
        draw_text(
            dc,
            "",
            &mut r,
            DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
        );
        assert_eq!(
            r,
            RECT {
                left: 10,
                top: 0,
                right: 200,
                bottom: 20
            },
            "nothing drawn, rect untouched"
        );
        draw_text(dc, "", &mut r, DT_SINGLELINE | DT_CALCRECT);
        assert_eq!(r.right, r.left, "an empty text measures zero wide");
        let mut m = RECT {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        };
        draw_text(dc, "abc", &mut m, DT_SINGLELINE | DT_CALCRECT);
        assert!(m.right > 0, "a real text still measures");
        let _ = DeleteDC(dc);
    }
}

#[test]
fn effective_theme_off_returns_base() {
    assert_eq!(
        effective_theme(&Theme::dark(), false, |_| panic!("read")),
        Theme::dark()
    );
}

#[test]
fn effective_theme_maps_system_colors() {
    let base = Theme {
        icon_theme: Some("x".into()),
        font: "F".into(),
        font_size: 13,
        ..Theme::dark()
    };
    let t = effective_theme(&base, true, fake);
    assert_eq!(
        (t.background, t.surface),
        (fake(COLOR_WINDOW), fake(COLOR_WINDOW))
    );
    assert_eq!(
        (t.text, t.secondary_text, t.border),
        (
            fake(COLOR_WINDOWTEXT),
            fake(COLOR_WINDOWTEXT),
            fake(COLOR_WINDOWTEXT)
        )
    );
    assert_eq!(
        (t.accent, t.selection),
        (fake(COLOR_HIGHLIGHT), fake(COLOR_HIGHLIGHT))
    );
    assert_eq!(
        t.contrast,
        Some(Contrast {
            highlight_text: fake(COLOR_HIGHLIGHTTEXT),
            hot: fake(COLOR_HOTLIGHT),
            gray: fake(COLOR_GRAYTEXT),
            button_face: fake(COLOR_BTNFACE),
            button_text: fake(COLOR_BTNTEXT)
        })
    );
    assert!(!t.dark && !t.mica);
    assert_eq!(
        (&t.name, &t.icon_theme, &t.font, t.font_size),
        (&base.name, &base.icon_theme, &base.font, base.font_size)
    );
}

#[test]
fn effective_theme_ignores_base_palette() {
    let lookups: [fn(SYS_COLOR_INDEX) -> u32; 2] = [
        |i| {
            if i == COLOR_WINDOW {
                0xFFFFFF
            } else if i == COLOR_WINDOWTEXT {
                0
            } else {
                0x0000FF
            }
        },
        |i| {
            if i == COLOR_WINDOW {
                0
            } else if i == COLOR_WINDOWTEXT {
                0xFFFFFF
            } else {
                0x0000FF
            }
        },
    ];
    for sys in lookups {
        let (a, b) = (
            effective_theme(&Theme::light(), true, sys),
            effective_theme(&Theme::dark(), true, sys),
        );
        assert_eq!(
            [
                a.background,
                a.surface,
                a.text,
                a.secondary_text,
                a.accent,
                a.selection,
                a.border
            ],
            [
                b.background,
                b.surface,
                b.text,
                b.secondary_text,
                b.accent,
                b.selection,
                b.border
            ]
        );
        assert_eq!(a.contrast, b.contrast);
        assert!(!a.dark && !b.dark);
    }
}

#[test]
fn hover_pressed_in_contrast() {
    let c = contrast_theme(Theme::dark());
    assert_eq!(
        (hover(&c), pressed_on(&c, c.background)),
        (c.background, c.selection)
    );
    let l = Theme::light();
    assert_eq!(
        (hover(&l), pressed_on(&l, l.background)),
        (
            blend(l.background, l.text, 0.05),
            blend(l.background, l.text, 0.14)
        )
    );
}

#[test]
fn roles_follow_the_design_table() {
    let (l, d) = (Theme::light(), Theme::dark());
    assert_eq!(
        [field_edge(&l), disabled_ink(&l), on_accent(&l)],
        [rgb(0x6A6E74), rgb(0x808389), 0xFF_FFFF]
    );
    assert_eq!(
        [field_edge(&d), disabled_ink(&d), on_accent(&d)],
        [rgb(0xA1A3AA), rgb(0x8C8E94), rgb(0x0F2338)]
    );
    assert_eq!(
        [
            primary_fill(&l, false, false),
            primary_fill(&l, true, false),
            primary_fill(&l, true, true)
        ],
        [l.accent, rgb(0x155AA9), rgb(0x13529B)]
    );
    assert_eq!(
        [
            primary_fill(&d, false, false),
            primary_fill(&d, true, false),
            primary_fill(&d, false, true)
        ],
        [d.accent, rgb(0x93C3FF), rgb(0x9DC8FF)]
    );
    assert_eq!(
        (
            hover(&l),
            pressed_on(&l, l.background),
            hover(&d),
            pressed_on(&d, d.background)
        ),
        (rgb(0xE6E7E9), rgb(0xD3D4D6), rgb(0x2F3032), rgb(0x414245))
    );
    // The spec's checked pairs, rounded down to two places.
    let at_least = |a: u32, b: u32, min: f32| {
        assert!(
            contrast_ratio(a, b) >= min,
            "{a:06X} on {b:06X}: {}",
            contrast_ratio(a, b)
        )
    };
    // Light secondary on selection meets 6.1 (6.28 measured); dark meets its 5.0 (5.13).
    at_least(l.secondary_text, l.selection, 6.1);
    // Neither stock accent clears 5.1 on its selection raw (light 4.99, dark 5.12), so the focus stroke takes
    // one 4% step away from the fill: light darkens to 5.30, dark lightens to 5.28.
    assert_eq!(
        [focus_color(&l, l.selection), focus_color(&d, d.selection)],
        [rgb(0x165EB1), rgb(0x8FC1FF)]
    );
    for t in [&l, &d] {
        at_least(t.secondary_text, t.surface, 6.1);
        at_least(t.secondary_text, t.selection, 5.0);
        at_least(focus_color(t, t.selection), t.selection, 5.1);
        at_least(field_edge(t), t.surface, 4.5);
        at_least(on_accent(t), t.accent, 6.0);
        at_least(on_accent(t), primary_fill(t, true, true), 6.0);
        assert_eq!(focus_color(t, t.surface), t.accent);
    }
}

#[test]
fn roles_of_a_persons_own_colors() {
    // A yellow accent: black labels, primary fills step toward white; the accent fails 3:1 on white, so focus
    // takes the text.
    let t = Theme {
        accent: rgb(0xFFD700),
        background: rgb(0xFAFAFA),
        secondary_text: rgb(0x707070),
        ..Theme::light()
    };
    assert_eq!(on_accent(&t), 0);
    assert_eq!(
        primary_fill(&t, true, false),
        blend(t.accent, 0xFF_FFFF, 0.08)
    );
    assert_eq!(
        primary_fill(&t, false, true),
        blend(t.accent, 0xFF_FFFF, 0.16)
    );
    assert_eq!(field_edge(&t), t.secondary_text);
    assert_eq!(
        disabled_ink(&t),
        blend(t.background, t.secondary_text, 0.70)
    );
    assert_eq!(focus_color(&t, 0xFF_FFFF), t.text);
    // Accent and text both unreadable on the fill: black or white.
    let flat = Theme {
        accent: rgb(0x808080),
        text: rgb(0x808080),
        ..Theme::light()
    };
    assert_eq!(focus_color(&flat, rgb(0x808080)), 0);
    // A navy accent takes white labels that step toward black.
    let navy = Theme {
        accent: rgb(0x102060),
        ..Theme::light()
    };
    assert_eq!(
        (on_accent(&navy), primary_fill(&navy, true, false)),
        (0xFF_FFFF, blend(navy.accent, 0, 0.08))
    );
}

#[test]
fn roles_in_contrast_are_system_colors() {
    let t = contrast_theme(Theme::dark());
    let c = t.contrast.unwrap();
    assert_eq!(
        [field_edge(&t), disabled_ink(&t), on_accent(&t)],
        [t.secondary_text, c.gray, c.highlight_text]
    );
    assert_eq!(
        [primary_fill(&t, true, false), primary_fill(&t, false, true)],
        [t.accent, t.selection]
    );
    assert_eq!(
        [focus_color(&t, t.surface), focus_color(&t, t.selection)],
        [t.text, c.highlight_text]
    );
}

#[test]
fn focus_ring_is_two_pixels_two_in() {
    on_dib(|dc, at| unsafe {
        focus_ring(
            dc,
            &RECT {
                left: 4,
                top: 4,
                right: 36,
                bottom: 36,
            },
            &Theme::light(),
            0xFF_FFFF,
            6,
            96,
        );
        let a = Theme::light().accent;
        let dib = (a & 0xFF) << 16 | (a & 0xFF00) | (a >> 16) & 0xFF;
        assert_eq!(
            (at(20, 6), at(20, 7)),
            (dib, dib),
            "2 px stroke from 2 px in"
        );
        assert_eq!(
            (at(20, 5), at(20, 8), at(20, 20)),
            (0xA06020, 0xA06020, 0xA06020),
            "nothing else"
        );
    });
}

#[test]
fn on_selection_only_in_contrast() {
    assert_eq!(on_selection(&Theme::light(), 0x123456), 0x123456);
    let c = contrast_theme(Theme::light());
    assert_eq!(
        on_selection(&c, 0x123456),
        c.contrast.unwrap().highlight_text
    );
}

#[test]
fn color_change_messages() {
    let hc = SPI_SETHIGHCONTRAST.0 as usize;
    assert!(is_color_change(WM_SYSCOLORCHANGE, 0, None));
    assert!(is_color_change(WM_THEMECHANGED, 0, None));
    assert!(is_color_change(WM_SETTINGCHANGE, hc, None));
    assert!(is_color_change(
        WM_SETTINGCHANGE,
        0,
        Some("ImmersiveColorSet")
    ));
    assert!(!is_color_change(WM_SETTINGCHANGE, 0, Some("intl")));
    assert!(!is_color_change(
        WM_SETTINGCHANGE,
        SPI_SETWORKAREA.0 as usize,
        None
    ));
    assert!(!is_color_change(WM_SIZE, 0, None));
}

#[test]
fn outline_round_draws_the_edge_only() {
    on_dib(|dc, at| unsafe {
        outline_round(
            dc,
            &RECT {
                left: 4,
                top: 4,
                right: 36,
                bottom: 36,
            },
            0,
            6,
            1,
        );
        assert_eq!(at(20, 4), 0, "the edge");
        assert_eq!(
            (at(20, 20), at(1, 1)),
            (0xA06020, 0xA06020),
            "inside and outside untouched"
        );
        hot_outline(
            dc,
            &RECT {
                left: 8,
                top: 8,
                right: 32,
                bottom: 32,
            },
            &Theme::light(),
            4,
            96,
        );
        assert_eq!(at(20, 8), 0xA06020, "no hot outline in a normal theme");
    });
}

#[test]
fn contrast_button_draws_system_colors() {
    let t = contrast_theme(Theme::light());
    let c = t.contrast.unwrap();
    let rc = RECT {
        left: 4,
        top: 4,
        right: 36,
        bottom: 36,
    };
    on_dib(|dc, at| unsafe {
        assert_eq!(
            contrast_button(dc, &rc, &t, false, false, false, 4),
            Some(c.button_text)
        );
        assert_eq!((at(20, 20), at(20, 4)), (c.button_face, c.button_text));
    });
    on_dib(|dc, at| unsafe {
        assert_eq!(
            contrast_button(dc, &rc, &t, true, false, false, 4),
            Some(c.highlight_text)
        );
        assert_eq!(at(20, 20), t.selection);
    });
    on_dib(|dc, at| unsafe {
        assert_eq!(
            contrast_button(dc, &rc, &t, false, false, true, 4),
            Some(c.gray)
        );
        assert_eq!(at(20, 4), c.gray);
    });
    on_dib(|dc, at| unsafe {
        assert_eq!(
            contrast_button(dc, &rc, &Theme::light(), false, true, false, 4),
            None
        );
        assert_eq!((at(20, 20), at(20, 4)), (0xA06020, 0xA06020));
    });
}

#[test]
fn text_scale_reads_and_clamps() {
    assert_eq!(clamp_text_scale(None), 100, "no value: 100 %");
    assert_eq!(
        [50, 100, 150, 200, 225, 300].map(|v| clamp_text_scale(Some(v))),
        [100, 100, 150, 200, 225, 225]
    );
}

#[test]
fn text_scale_grows_fonts_and_metrics() {
    // A 9 pt font at 96 DPI and text size 100 / 150 / 200 / 225 %.
    assert_eq!(
        [100, 150, 200, 225].map(|p| font_height(9, 96, p)),
        [-12, -18, -24, -27]
    );
    // A 44 px bar, scaled the way ui::layout does with text_dpi.
    assert_eq!(
        [100, 150, 200, 225].map(|p| 44 * scaled_dpi(96, p) as i32 / 96),
        [44, 66, 88, 99]
    );
    // Text size on top of display scaling multiplies.
    assert_eq!(scaled_dpi(144, 150), 216);
    assert_eq!(font_height(9, 240, 225), -68);
}

#[test]
fn display_scaling_100_to_250() {
    let dpis = [96, 120, 144, 168, 192, 240];
    assert_eq!(
        dpis.map(|d| scaled_dpi(d, 100)),
        dpis,
        "100 % text size leaves the DPI alone"
    );
    assert_eq!(
        dpis.map(|d| font_height(9, d, 100)),
        [-12, -15, -18, -21, -24, -30]
    );
    // The default step, through the pure conversion: the process-wide setting is not touched.
    assert_eq!(dpis.map(|d| radius_px(3, d)), [3, 3, 4, 5, 6, 7]);
}

#[test]
fn corner_radius_steps_are_square_default_and_rounder() {
    let dpis = [96, 120, 144, 168, 192, 240];
    assert_eq!(
        dpis.map(|d| radius_px(0, d)),
        [0; 6],
        "0 DIP is square at every DPI"
    );
    assert_eq!(dpis.map(|d| radius_px(6, d)), [6, 7, 9, 10, 12, 15]);
    // Anything but 0/3/6 falls back to the default step.
    assert_eq!(dpis.map(|d| radius_px(5, d)), dpis.map(|d| radius_px(3, d)));
    // The rounder step fits the shortest pill/field geometry (32 DIP: Home pills, palette
    // field and rows): its diameter never exceeds that height.
    for dpi in dpis {
        assert!(2 * radius_px(6, dpi) <= 32 * dpi as i32 / 96, "dpi {dpi}");
    }
}

#[test]
fn compare_tints_differ_and_none_in_contrast() {
    let light = Theme::light();
    let tints: Vec<u32> = (0..3).filter_map(|k| compare_tint(&light, k)).collect();
    assert_eq!(tints.len(), 3);
    assert!(
        tints.iter().all(|&c| c != light.surface) && tints[0] != tints[1] && tints[1] != tints[2]
    );
    assert_eq!(compare_tint(&light, 3), None);
    let contrast = effective_theme(&light, true, |_| 0x00FF_FFFF);
    assert!((0..3).all(|k| compare_tint(&contrast, k).is_none()));
}

#[test]
fn blend_endpoints_and_mid() {
    assert_eq!(blend(0x102030, 0xF0E0D0, 0.0), 0x102030);
    assert_eq!(blend(0x102030, 0xF0E0D0, 1.0), 0xF0E0D0);
    assert_eq!(blend(0x000000, 0xFEFEFE, 0.5), 0x7F7F7F);
    assert_eq!(blend(0x000000, 0xFFFFFF, 2.0), 0xFFFFFF);
}

#[test]
fn corner_coverage() {
    let r = 10;
    assert_eq!(
        coverage(r - 1, r - 1, r),
        1.0,
        "next to the center: all card"
    );
    assert_eq!(coverage(0, 0, r), 0.0, "the far corner: all frame");
    let arc = coverage(3, 2, r);
    assert!(
        arc > 0.0 && arc < 1.0,
        "the arc crosses pixel (3, 2): {arc}"
    );
    assert_eq!(coverage(0, r - 1, r), coverage(r - 1, 0, r), "symmetric");
}

#[test]
fn painted_corners_blend_and_repaint_the_same() {
    unsafe {
        let dc = CreateCompatibleDC(None);
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: 40,
                biHeight: -40,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits = std::ptr::null_mut();
        let bmp = CreateDIBSection(Some(dc), &info, DIB_RGB_COLORS, &mut bits, None, 0).unwrap();
        let old = SelectObject(dc, bmp.into());
        let rc = RECT {
            left: 0,
            top: 0,
            right: 40,
            bottom: 40,
        };
        let surface = CreateSolidBrush(COLORREF(0x2060A0));
        FillRect(dc, &rc, surface);
        // Read the bitmap's memory (0x00RRGGBB), not GetPixel.
        let px = std::slice::from_raw_parts(bits as *const u32, 1600);
        let at = |x: usize, y: usize| {
            let _ = GdiFlush();
            px[y * 40 + x] & 0xFF_FFFF
        };
        paint_corners(dc, &rc, 10, 0x000000);
        let first: Vec<u32> = (0..40)
            .flat_map(|y| (0..40).map(move |x| (x, y)))
            .map(|(x, y)| at(x, y))
            .collect();
        assert_eq!(
            (at(0, 0), at(39, 0), at(0, 39), at(39, 39)),
            (0, 0, 0, 0),
            "every corner is the frame"
        );
        assert_eq!(
            (at(20, 20), at(9, 9), at(30, 30)),
            (0xA06020, 0xA06020, 0xA06020),
            "the card untouched"
        );
        let mid = at(3, 2);
        assert!(
            mid & 0xFF > 0 && mid & 0xFF < 0x20,
            "the arc pixel is a blend: {mid:#08x}"
        );
        assert_eq!(at(36, 2), mid, "mirrored");
        paint_corners(dc, &rc, 10, 0x000000);
        let second: Vec<u32> = (0..40)
            .flat_map(|y| (0..40).map(move |x| (x, y)))
            .map(|(x, y)| at(x, y))
            .collect();
        assert_eq!(first, second, "idempotent");
        SelectObject(dc, old);
        let _ = DeleteObject(surface.into());
        let _ = DeleteObject(bmp.into());
        let _ = DeleteDC(dc);
    }
}

#[test]
fn fonts_valid() {
    let t = Theme::light();
    let ui = ui_font(&t, 96);
    assert!(!ui.is_invalid());
    println!("ui face: {} (requested {})", face_of(ui), t.font);
    let ic = icon_font(96, 16);
    assert!(!ic.is_invalid());
    let icf = face_of(ic);
    println!("icon face: {icf}");
    assert!(icf == "Segoe Fluent Icons" || icf == "Segoe MDL2 Assets");
    let m = mono_font(96, 10);
    assert!(!m.is_invalid());
    let mf = face_of(m);
    println!("mono face: {mf}");
    assert!(mf == "Cascadia Mono" || mf == "Consolas");
}

#[test]
fn apply_does_not_panic() {
    unsafe {
        let icc = INITCOMMONCONTROLSEX {
            dwSize: size_of::<INITCOMMONCONTROLSEX>() as u32,
            dwICC: ICC_LISTVIEW_CLASSES,
        };
        let _ = InitCommonControlsEx(&icc);
        let parent = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("STATIC"),
            PCWSTR::null(),
            WS_OVERLAPPEDWINDOW,
            0,
            0,
            800,
            600,
            None,
            None,
            None,
            None,
        )
        .unwrap();
        let list = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("SysListView32"),
            PCWSTR::null(),
            WS_CHILD,
            0,
            0,
            300,
            200,
            Some(parent),
            None,
            None,
            None,
        )
        .unwrap();
        // A host or CI session can have visual styles disabled entirely.
        // Establish availability before disabling and restoring this HWND.
        apply_control(list, &Theme::light());
        let baseline = OpenThemeData(Some(list), w!("ListView"));
        let theme_available = !baseline.is_invalid();
        if theme_available {
            let _ = CloseThemeData(baseline);
        }
        let _ = SetWindowTheme(list, w!(""), w!(""));
        for t in [contrast_theme(Theme::light()), Theme::light(), Theme::dark()] {
            apply_window(parent, &t);
            apply_list(list, &t, true);
            // Restore the real native ListView theme even after it was
            // previously disabled; scrollbar styling belongs to the HWND.
            if t.contrast.is_none() && theme_available {
                let probe = OpenThemeData(Some(list), w!("ListView"));
                assert!(!probe.is_invalid());
                let _ = CloseThemeData(probe);
            }
            apply_control(list, &t);
            let b = Brushes::new(&t);
            let dc = GetDC(Some(parent));
            assert_eq!(ctl_color(dc, &t, &b), b.surface);
            ReleaseDC(Some(parent), dc);
            pump();
        }
        assert_eq!(
            SendMessageW(list, LVM_GETTEXTCOLOR, None, None).0 as u32,
            Theme::dark().text
        );
        DestroyWindow(parent).unwrap();
    }
}

#[test]
fn mac_palette_contrast_and_caption_fallback() {
    // The defaults are the Mac-inspired palettes; the mac-* names are aliases of them.
    assert_eq!(Theme::mac_light().background, Theme::light().background);
    assert_eq!(Theme::mac_dark().background, Theme::dark().background);
    for mut t in [Theme::light(), Theme::dark(), Theme::mac_light(), Theme::mac_dark()] {
        assert!(t.mac_inspired());
        for bg in [t.background, t.surface, t.selection] {
            assert!(contrast_ratio(t.text, bg) >= 4.5);
            assert!(contrast_ratio(t.secondary_text, bg) >= 4.5);
        }
        assert!(contrast_ratio(on_accent(&t), t.accent) >= 4.5);
        assert_eq!(backdrop_type(&t), DWMSBT_TABBEDWINDOW);
        assert_eq!(caption_color(&t, true), COLORREF(DWMWA_COLOR_DEFAULT));
        assert_eq!(caption_color(&t, false), COLORREF(t.background));
        t.mica = false;
        assert_eq!(backdrop_type(&t), DWMSBT_NONE);
        assert_eq!(caption_color(&t, true), COLORREF(t.background));
        let hc = contrast_theme(t);
        assert!(!hc.mac_inspired());
        assert_eq!(backdrop_type(&hc), DWMSBT_NONE);
    }
    // A custom theme keeps the main-window backdrop.
    let custom = Theme {
        name: "ricky".into(),
        ..Theme::light()
    };
    assert!(!custom.mac_inspired());
    assert_eq!(backdrop_type(&custom), DWMSBT_MAINWINDOW);
}

#[test]
fn flat_surface_fills_exact_rect_and_hover_uses_its_surface() {
    on_dib(|dc, at| unsafe {
        fill_round(
            dc,
            &RECT {
                left: 4,
                top: 4,
                right: 12,
                bottom: 12,
            },
            0,
            0,
        );
        assert_eq!(at(4, 4), 0);
        assert_eq!(at(11, 11), 0);
        assert_eq!(at(12, 11), 0xA06020);
        assert_eq!(at(11, 12), 0xA06020);
    });
    let t = Theme::light();
    assert_eq!(hover_on(&t, t.surface), blend(t.surface, t.text, 0.05));
    assert_ne!(hover_on(&t, t.surface), t.selection);
}

#[test]
fn selection_state_image_mask_does_not_paint_an_empty_box() {
    use windows::Win32::UI::Controls::{
        ILD_TRANSPARENT,
        ImageList_Destroy,
        ImageList_Draw,
        ImageList_GetIconSize,
        ImageList_GetImageCount,
    };
    on_dib(|dc, at| unsafe {
        let checks = crate::ui::check_images(&Theme::light(), 96, true);
        assert!(!checks.is_invalid());
        assert_eq!(ImageList_GetImageCount(checks), 2);
        let (mut width, mut height) = (0, 0);
        assert!(ImageList_GetIconSize(checks, Some(&mut width), Some(&mut height)).as_bool());
        assert_eq!((width, height), (16, 16));
        assert!(ImageList_Draw(checks, 0, dc, 2, 2, ILD_TRANSPARENT).as_bool());
        assert!((2..18).all(|y| (2..18).all(|x| at(x, y) == 0xA06020)));
        assert!(ImageList_Draw(checks, 1, dc, 2, 2, ILD_TRANSPARENT).as_bool());
        assert!((2..18).any(|y| (2..18).any(|x| at(x, y) != 0xA06020)));
        let _ = ImageList_Destroy(Some(checks));
    });
}

#[test]
fn unified_row_fill_respects_state_precedence_and_actual_surface() {
    for theme in [Theme::light(), Theme::dark()] {
        let surface = theme.background;
        let tint = blend(surface, 0x00AA_5500, 0.2);
        assert_eq!(row_fill(&theme, surface, false, false, None), surface);
        assert_eq!(row_fill(&theme, surface, false, false, Some(tint)), tint);
        assert_eq!(
            row_fill(&theme, surface, false, true, Some(tint)),
            hover_on(&theme, surface)
        );
        assert_eq!(
            row_fill(&theme, surface, true, true, Some(tint)),
            theme.selection
        );
    }
}

#[test]
fn divider_is_paint_only_centered_and_bounded_in_gap() {
    let gap = RECT {
        left: 10,
        top: 20,
        right: 18,
        bottom: 100,
    };
    let line = divider_line(gap, true, 2).unwrap();
    assert_eq!(
        (line.left, line.top, line.right, line.bottom),
        (13, 20, 15, 100)
    );
    let gap = RECT {
        left: 0,
        top: 30,
        right: 100,
        bottom: 31,
    };
    let line = divider_line(gap, false, 2).unwrap();
    assert_eq!(
        (line.left, line.top, line.right, line.bottom),
        (0, 30, 100, 31)
    );
    assert!(divider_line(RECT::default(), true, 1).is_none());
}

#[test]
fn checked_command_uses_accessible_selected_ink() {
    for mut t in [Theme::light(), Theme::dark()] {
        assert!(contrast_ratio(checked_ink(&t), t.selection) >= 4.5);
        t.accent = t.selection;
        assert_eq!(checked_ink(&t), t.text);
    }
}

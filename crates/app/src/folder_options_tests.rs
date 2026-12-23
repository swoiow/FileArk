use rexplorer_core::i18n::{AR, ES, Table, ZH};
use rexplorer_core::settings::Theme;

use super::*;

#[test]
fn categories_dock_only_when_measured_regions_fit() {
    for (nav, form, gaps) in [(160, 320, 48), (240, 500, 72), (320, 640, 96)] {
        let boundary = nav + form + gaps;
        assert!(!dock_categories(boundary - 1, nav, form, gaps));
        assert!(dock_categories(boundary, nav, form, gaps));
        assert!(dock_categories(boundary + 200, nav, form, gaps));
    }
}

#[test]
fn form_width_is_bounded_and_scrolls_only_below_minimum() {
    for (min, max) in [(320, 720), (500, 1200), (640, 1440)] {
        assert_eq!(form_width(min - 100, min, max), min);
        assert_eq!(form_width(min, min, max), min);
        assert_eq!(form_width(min + 100, min, max), min + 100);
        assert_eq!(form_width(max + 400, min, max), max);
    }
}

#[test]
fn each_preference_has_one_control_and_every_category_has_a_form() {
    let mut ids = std::collections::HashSet::new();
    for c in CTLS.iter().filter(|c| c.id >= 0) {
        assert!(ids.insert(c.id), "duplicate control {}", c.id);
    }
    for page in 0..PAGES.len() {
        assert!(CTLS.iter().any(|c| c.page == page && c.id >= 0));
    }
    assert_eq!(CTLS[at(ID_DEFAULT_VIEW)].page, VIEWS);
    assert_eq!(CTLS[at(ID_THEME)].page, APPEARANCE);
    assert_eq!(CTLS[at(ID_LANGUAGE)].page, APPEARANCE);
    for id in [ID_RADIUS_0, ID_RADIUS_3, ID_RADIUS_6] {
        assert_eq!(CTLS[at(id)].page, APPEARANCE);
        assert!(
            CTLS[at(id)].kind == Kind::Radio(5),
            "one radio group for the three steps"
        );
    }
    assert_eq!(CTLS[at(ID_DENSITY_COMPACT)].page, VIEWS);
    assert_eq!(CTLS[at(ID_MENU_EDITOR)].page, CONTEXT_MENU);
    assert_eq!(CTLS[at(ID_COLLAPSE_WINDOWS_MENU)].page, CONTEXT_MENU);
    assert!(CTLS[at(ID_COLLAPSE_WINDOWS_MENU)].kind == Kind::Check);
    assert_eq!(CTLS[at(ID_TERMINAL)].page, GENERAL);
    assert!(CTLS[at(ID_TERMINAL)].kind == Kind::Combo);
    assert_eq!(TERMINALS.len(), 5);
    assert_eq!(TERMINALS[0].0, TerminalKind::Auto);
    for (_, label) in TERMINALS {
        for lang in [None, Some(ES), Some(AR), Some(ZH)] {
            assert!(!Table::new(lang).get(label).is_empty());
        }
    }
    assert_eq!(CTLS[at(ID_SHORTCUT_EDITOR)].page, SHORTCUTS);
    assert_eq!(CTLS[at(ID_CONFIG)].page, ADVANCED);
}

/// At the narrowest form (the measured 32-digit minimum, narrower than
/// `geometry`'s own text space), every localized label's row contains the
/// whole label: wrapped height fits the row height, and a check/radio label
/// drawn with `label_layout`'s own rect and flags needs no ellipsis.
#[test]
fn narrow_long_localized_labels_wrap_instead_of_disappearing() {
    unsafe {
        let dc = CreateCompatibleDC(None);
        for raw in [96, 120, 144, 168, 216] {
            let font = theme::ui_font(&Theme::light(), raw);
            let dpi = theme::text_dpi(raw) as i32;
            for lang in [None, Some(ES), Some(AR), Some(ZH)] {
                let table = Table::new(lang);
                let width = text_width(dc, font, "00000000000000000000000000000000");
                for c in CTLS.iter().filter(|c| !c.text.is_empty()) {
                    let label = table.get(c.text);
                    assert!(!label.is_empty(), "{}", c.text);
                    let available = (width
                        - if matches!(c.kind, Kind::Check | Kind::Radio(_)) {
                            24 * dpi / 96
                        } else {
                            0
                        })
                    .max(1);
                    let lines = wrapped_height(dc, font, label, available);
                    let height = row_height(c.kind, dpi, lines, ROW * dpi / 96);
                    assert!(height >= lines, "{} at {raw}: {height} < {lines}", c.text);
                    if matches!(c.kind, Kind::Check | Kind::Radio(_)) {
                        let room = RECT {
                            right: available,
                            bottom: height,
                            ..Default::default()
                        };
                        let (rect, w, flags) = label_layout(dc, font, label, room, dpi);
                        let mut need = rect;
                        let old = SelectObject(dc, font.into());
                        theme::draw_text(dc, label, &mut need, flags | DT_CALCRECT | DT_NOPREFIX);
                        SelectObject(dc, old);
                        assert!(
                            need.right - need.left <= rect.right - rect.left
                                && need.bottom - need.top <= rect.bottom - rect.top
                                && rect.bottom <= room.bottom,
                            "{} at {raw}: need {need:?} in {rect:?}",
                            c.text
                        );
                        if flags.contains(DT_SINGLELINE) {
                            assert!(w <= available, "{} ellipsized at {raw}", c.text);
                        }
                    }
                }
            }
            let _ = DeleteObject(font.into());
        }
        let _ = DeleteDC(dc);
    }
}

/// The search-contents check label shows whole at 100% and 225% text size in
/// every built-in language, in the narrowest form's geometry.
#[test]
fn folder_options_search_contents_label_shows_whole() {
    unsafe {
        let dc = CreateCompatibleDC(None);
        for raw in [96, 216] {
            let font = theme::ui_font(&Theme::light(), raw);
            let dpi = theme::text_dpi(raw) as i32;
            for lang in [None, Some(ES), Some(AR), Some(ZH)] {
                let label = Table::new(lang).get("fo.search_contents").to_string();
                assert_eq!(CTLS[at(ID_CONTENTS)].text, "fo.search_contents");
                let available = (text_width(dc, font, "00000000000000000000000000000000")
                    - 24 * dpi / 96)
                    .max(1);
                let lines = wrapped_height(dc, font, &label, available);
                let room = RECT {
                    right: available,
                    bottom: row_height(Kind::Check, dpi, lines, ROW * dpi / 96),
                    ..Default::default()
                };
                let (rect, w, flags) = label_layout(dc, font, &label, room, dpi);
                let mut need = rect;
                let old = SelectObject(dc, font.into());
                theme::draw_text(dc, &label, &mut need, flags | DT_CALCRECT | DT_NOPREFIX);
                SelectObject(dc, old);
                assert!(
                    need.right - need.left <= rect.right - rect.left
                        && need.bottom - need.top <= rect.bottom - rect.top
                        && rect.top >= room.top
                        && rect.bottom <= room.bottom,
                    "{lang:?} at {raw}: need {need:?} in {rect:?} of {room:?}"
                );
                if flags.contains(DT_SINGLELINE) {
                    assert!(w <= available, "{lang:?} ellipsized at {raw}");
                }
            }
            let _ = DeleteObject(font.into());
        }
        let _ = DeleteDC(dc);
    }
}

#[test]
fn expand_to_folder_is_written_only_when_it_differs_from_explorer() {
    assert_eq!(expand_choice(None, false, false, false), None);
    assert_eq!(expand_choice(None, false, true, true), None);
    assert_eq!(expand_choice(None, false, false, true), Some(true));
    assert_eq!(expand_choice(None, false, true, false), Some(false));
    assert_eq!(
        expand_choice(Some(true), false, true, true),
        Some(true),
        "once chosen, kept"
    );
    assert_eq!(expand_choice(Some(true), false, false, false), Some(false));
    // Restore defaults: the box shows Explorer's setting, and the key goes, so it follows Explorer's again.
    assert_eq!(expand_choice(Some(true), true, false, false), None);
    assert_eq!(expand_choice(Some(false), true, true, true), None);
    assert_eq!(
        expand_choice(Some(true), true, false, true),
        Some(true),
        "then ticked again: chosen"
    );
}

#[test]
fn footer_faces_cannot_draw_over_adjacent_buttons_or_leak_dc_state() {
    unsafe {
        let dc = CreateCompatibleDC(None);
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: 180,
                biHeight: -40,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits = std::ptr::null_mut();
        let bitmap = CreateDIBSection(Some(dc), &info, DIB_RGB_COLORS, &mut bits, None, 0).unwrap();
        let old = SelectObject(dc, bitmap.into());
        let whole = RECT {
            left: 0,
            top: 0,
            right: 180,
            bottom: 40,
        };
        let button = RECT {
            left: 20,
            top: 4,
            right: 80,
            bottom: 34,
        };
        let original = 0x0000_FF00;
        let outside = 0x0000_FFFF;
        solid(dc, &whole, outside);
        let _ = SetTextColor(dc, COLORREF(original));
        let _ = IntersectClipRect(dc, 0, 0, 70, 40);
        assert!(with_item_clip(dc, button, || {
            // Even a painter's overdraw (e.g. the +1 in fill_round) cannot
            // cross the item's boundary, nor its original window clip.
            solid(dc, &whole, 0);
            let _ = SetTextColor(dc, COLORREF(0x00FF_FFFF));
        }));
        assert_eq!(GetTextColor(dc), COLORREF(original));
        let mut after = RECT::default();
        assert_eq!(GetClipBox(dc, &mut after), SIMPLEREGION);
        assert_eq!(after, RECT { right: 70, ..whole });
        let _ = SelectClipRgn(dc, None);
        assert_eq!(GetPixel(dc, 19, 20), COLORREF(outside));
        assert_eq!(GetPixel(dc, 20, 20), COLORREF(0));
        assert_eq!(GetPixel(dc, 69, 20), COLORREF(0));
        assert_eq!(GetPixel(dc, 70, 20), COLORREF(outside));
        assert_eq!(GetPixel(dc, 35, 34), COLORREF(outside));
        let _ = SelectObject(dc, old);
        let _ = DeleteObject(bitmap.into());
        let _ = DeleteDC(dc);
    }
}

#[test]
fn footer_and_form_buttons_keep_distinct_surfaces() {
    for t in [Theme::light(), Theme::dark()] {
        for id in [IDOK.0, IDCANCEL.0, ID_APPLY, ID_CATEGORY_FIRST] {
            assert_eq!(button_outside(&t, id), t.background);
        }
        assert_eq!(button_outside(&t, ID_MENU_EDITOR), t.surface);
        assert_eq!(button_outside(&t, ID_RESTORE), t.surface);
    }
}

#[test]
fn right_click_view_and_sort_have_independent_context_menu_controls() {
    assert_ne!(ID_CONTEXT_VIEW, ID_CONTEXT_SORT);
    for (id, key) in [
        (ID_CONTEXT_VIEW, "fo.context_menu_view"),
        (ID_CONTEXT_SORT, "fo.context_menu_sort"),
    ] {
        let control = &CTLS[at(id)];
        assert_eq!(control.id, id);
        assert_eq!(control.page, CONTEXT_MENU);
        assert!(control.kind == Kind::Check);
        assert_eq!(control.text, key);
    }
    let p = Profile::default_profile();
    assert!(!p.context_menu_view && !p.context_menu_sort);
}

use rexplorer_core::i18n::{AR, ES, Table, ZH};
use rexplorer_core::settings::Theme;

use super::*;

/// Every text of the dialog shows whole at 100 % and 225 % text size, in English, Spanish, Arabic and Chinese: each control inside the
/// page, each label, option, button and hint in its box, and each row of the advanced list in the list's width.
#[test]
fn every_text_of_the_dialog_fits_its_place_at_both_text_sizes_in_every_language() {
    unsafe {
        let dc = CreateCompatibleDC(None);
        let scrollbar = GetSystemMetrics(SM_CXVSCROLL);
        let mut cut = Vec::new();
        // 96, 120 and 144 are the usual display scales; 216 is 225 % text size on a 100 % display.
        for raw in [96, 120, 144, 168, 216] {
            let font = theme::ui_font(&Theme::light(), raw);
            let dpi = theme::text_dpi(raw) as i32;
            for (name, lang) in [("en", None), ("es", Some(ES)), ("ar", Some(AR)), ("zh", Some(ZH))]
            {
                let table = Table::new(lang);
                let mut check = |what: &str, need: i32, have: i32| {
                    if need > have {
                        cut.push(format!("{name} at {raw}: {what} needs {need} of {have}"));
                    }
                };
                let (page_w, page_h) = (PAGE.2 * dpi / 96, PAGE.3 * dpi / 96);
                for ctl in &CTLS {
                    let r = pos(ctl.r, dpi);
                    check(
                        &format!("{} inside the page (right)", ctl.text),
                        r.right,
                        page_w,
                    );
                    check(
                        &format!("{} inside the page (bottom)", ctl.text),
                        r.bottom,
                        page_h,
                    );
                    let label = table.get(ctl.text).to_string();
                    let width = r.right - r.left;
                    match ctl.kind {
                        Kind::Push => check(
                            ctl.text,
                            text_width(dc, font, &label) + 16 * dpi / 96,
                            width,
                        ),
                        Kind::Label => check(ctl.text, text_width(dc, font, &label), width),
                        Kind::Hint if r.bottom - r.top > 30 * dpi / 96 => {
                            let mut calc = RECT { bottom: 0, ..r };
                            text_calc(dc, font, &label, &mut calc);
                            check(ctl.text, calc.bottom - calc.top, r.bottom - r.top);
                        }
                        Kind::Hint => check(ctl.text, text_width(dc, font, &label), width),
                        Kind::Check | Kind::Radio(_) => {
                            let room = RECT {
                                left: r.left + 24 * dpi / 96,
                                ..r
                            };
                            let (_, w, _) = label_layout(dc, font, &label, room, dpi);
                            check(ctl.text, w, room.right - room.left);
                        }
                        _ => {}
                    }
                }
                // The advanced list: its text starts after the row's indent and box, and ends before the scroll bar.
                let list = pos(CTLS[at(ID_LIST)].r, dpi);
                for row in list_rows().iter().filter(|r| r.kind != Kind::Header) {
                    let room = (list.right - list.left)
                        - scrollbar * raw as i32 / 96
                        - 16 * dpi / 96
                        - row.level * 18 * dpi / 96
                        - 24 * dpi / 96;
                    // A 4 % margin: the same text measures a little differently at each display scale.
                    check(
                        row.text,
                        text_width(dc, font, table.get(row.text)) * 104 / 100,
                        room,
                    );
                }
            }
            let _ = DeleteObject(font.into());
        }
        let _ = DeleteDC(dc);
        assert!(cut.is_empty(), "{cut:#?}");
    }
}

/// `r`'s bottom set to what `label` needs wrapped to its width.
unsafe fn text_calc(dc: HDC, font: HFONT, label: &str, r: &mut RECT) {
    let old = SelectObject(dc, font.into());
    theme::draw_text(dc, label, r, DT_CALCRECT | DT_WORDBREAK | DT_NOPREFIX);
    SelectObject(dc, old);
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
fn folder_options_search_contents_label_shows_whole() {
    // The dialog's own layout and font, at 100 % and at 225 % text size, in every built-in language.
    unsafe {
        let dc = CreateCompatibleDC(None);
        for raw in [96, 216] {
            let font = theme::ui_font(&Theme::light(), raw);
            let dpi = theme::text_dpi(raw) as i32;
            for lang in [None, Some(ES), Some(AR)] {
                let label = Table::new(lang).get("fo.search_contents").to_string();
                let r = pos(CTLS[at(ID_CONTENTS)].r, dpi);
                let room = RECT {
                    left: r.left + 24 * dpi / 96,
                    ..r
                };
                let (tr, width, flags) = label_layout(dc, font, &label, room, dpi);
                // What the label's drawing needs, in the place and with the flags it is drawn with.
                let mut need = tr;
                let old = SelectObject(dc, font.into());
                theme::draw_text(dc, &label, &mut need, flags | DT_CALCRECT | DT_NOPREFIX);
                SelectObject(dc, old);
                let at = format!("{lang:?} at {raw}: need {need:?} in {tr:?} of {r:?}");
                assert!(
                    need.right - need.left <= tr.right - tr.left
                        && need.bottom - need.top <= tr.bottom - tr.top,
                    "cut: {at}"
                );
                assert!(
                    tr.top >= r.top && tr.bottom <= r.bottom && width <= room.right - room.left,
                    "outside its box: {at}"
                );
            }
            let _ = DeleteObject(font.into());
        }
        let _ = DeleteDC(dc);
    }
}

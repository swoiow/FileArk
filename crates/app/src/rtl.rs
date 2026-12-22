//! Right-to-left layout (#39), on only when the language file's `[meta]` says `direction=rtl`: a left-to-right
//! language takes none of these branches. Windows mirrors a WS_EX_LAYOUTRTL window and every child of it (client
//! coordinates, mouse positions, painting run from the right), so the controls keep their left-to-right layout,
//! hit-testing and drag arithmetic unchanged. What the mirroring leaves undone is here.

use rexplorer_core::i18n::is_rtl;
use windows::Win32::Foundation::{HWND, POINT, RECT};
use windows::Win32::Graphics::Gdi::{
    DC_LAYOUT,
    DRAW_TEXT_FORMAT,
    DT_RTLREADING,
    GetLayout,
    HDC,
    LAYOUT_RTL,
    SetLayout,
};
use windows::Win32::UI::Controls::{TASKDIALOG_FLAGS, TDF_RTL_LAYOUT};
use windows::Win32::UI::Input::KeyboardAndMouse::{VIRTUAL_KEY, VK_LEFT, VK_RIGHT};
use windows::Win32::UI::WindowsAndMessaging::{
    GWL_EXSTYLE,
    GetWindowLongW,
    MB_RIGHT,
    MB_RTLREADING,
    MESSAGEBOX_STYLE,
    TPM_LAYOUTRTL,
    TRACK_POPUP_MENU_FLAGS,
    WINDOW_EX_STYLE,
    WS_EX_LAYOUTRTL,
    WS_EX_RTLREADING,
};

/// Extended style of a top-level window or dialog: mirrored, its children with it.
pub fn layout() -> WINDOW_EX_STYLE {
    if is_rtl() {
        WS_EX_LAYOUTRTL
    } else {
        WINDOW_EX_STYLE(0)
    }
}

/// Extended style of an Edit holding the user's own words (search, palette); paths stay left to right.
pub fn reading() -> WINDOW_EX_STYLE {
    if is_rtl() {
        WS_EX_RTLREADING
    } else {
        WINDOW_EX_STYLE(0)
    }
}

/// DrawText flags for the words `s` (not glyphs) drawn on `dc`. In a right-to-left language a text reads the way
/// its first strong character does (Unicode's paragraph rule): "Windows (C:)" left to right, an Arabic sentence
/// that starts with a number right to left. A mirrored DC already reads right to left and DT_RTLREADING turns it
/// back to left to right, so the flag goes on exactly when the wanted order and the DC's own differ.
pub fn text(dc: HDC, s: &[u16], f: DRAW_TEXT_FORMAT) -> DRAW_TEXT_FORMAT {
    if !is_rtl() {
        return f;
    }
    let layout = unsafe { GetLayout(dc) };
    reading_flags(
        f,
        first_strong_rtl(s).unwrap_or(true),
        layout != u32::MAX && layout & LAYOUT_RTL.0 != 0,
    )
}

fn reading_flags(f: DRAW_TEXT_FORMAT, want_rtl: bool, dc_rtl: bool) -> DRAW_TEXT_FORMAT {
    if want_rtl != dc_rtl {
        f | DT_RTLREADING
    } else {
        f
    }
}

/// Direction of the first strong character of `s`: right to left for a Hebrew or Arabic letter (and the RLM and
/// ALM marks), left to right for any other letter (and LRM), None when it has none (digits and punctuation only).
fn first_strong_rtl(s: &[u16]) -> Option<bool> {
    char::decode_utf16(s.iter().copied()).flatten().find_map(|c| match c {
        '\u{200E}' => Some(false),
        '\u{200F}' | '\u{061C}' => Some(true),
        c if c.is_alphabetic() => Some(matches!(c, '\u{0590}'..='\u{08FF}' | '\u{FB1D}'..='\u{FDFF}' | '\u{FE70}'..='\u{FEFC}')),
        _ => None,
    })
}

pub fn message_box() -> MESSAGEBOX_STYLE {
    if is_rtl() {
        MB_RTLREADING | MB_RIGHT
    } else {
        MESSAGEBOX_STYLE(0)
    }
}

pub fn task_dialog() -> TASKDIALOG_FLAGS {
    if is_rtl() {
        TDF_RTL_LAYOUT
    } else {
        TASKDIALOG_FLAGS(0)
    }
}

/// A menu opens leftwards from its point: the points are the start (logical left) of what it drops from.
/// TPM_LAYOUTRTL mirrors the alignment flags too: its default left alignment already puts the menu's right edge
/// at the point (TPM_RIGHTALIGN with it opened the menu rightwards, seen live).
pub fn menu() -> TRACK_POPUP_MENU_FLAGS {
    if is_rtl() {
        TPM_LAYOUTRTL
    } else {
        TRACK_POPUP_MENU_FLAGS(0)
    }
}

/// Where a menu under screen rectangle `r` starts (see `menu`).
pub fn menu_x(r: &RECT) -> i32 {
    start_x(r, is_rtl())
}

/// Gives a memory DC `like`'s layout; call after its bitmap is selected. A double buffer drawn left to right
/// comes back flipped (text mirrored) from the BitBlt to a mirrored window DC, and a picture blitted from a plain
/// DC into a mirrored buffer comes out mirrored: both DCs of a copy take the same layout.
pub unsafe fn match_dc(mem: HDC, like: HDC) {
    if is_rtl() {
        unsafe { SetLayout(mem, DC_LAYOUT(GetLayout(like))) };
    }
}

/// A Segoe Fluent Icons code point that points along the reading direction, turned around.
pub fn glyph(c: char) -> char {
    mirror_glyph(c, is_rtl())
}

/// Left and Right swap meaning in a mirrored strip (tabs, breadcrumb, toolbars, Home): Left moves to the next item.
pub fn key(k: VIRTUAL_KEY) -> VIRTUAL_KEY {
    swap_arrow(k, is_rtl())
}

fn start_x(r: &RECT, rtl: bool) -> i32 {
    if rtl { r.right } else { r.left }
}

const GLYPH_PAIRS: [(char, char); 2] = [('\u{E72B}', '\u{E72A}'), ('\u{E76B}', '\u{E76C}')]; // Back/Forward, ChevronLeft/Right

fn mirror_glyph(c: char, rtl: bool) -> char {
    if !rtl {
        return c;
    }
    GLYPH_PAIRS
        .iter()
        .find_map(|&(a, b)| {
            if c == a {
                Some(b)
            } else if c == b {
                Some(a)
            } else {
                None
            }
        })
        .unwrap_or(c)
}

fn swap_arrow(k: VIRTUAL_KEY, rtl: bool) -> VIRTUAL_KEY {
    match k {
        VK_LEFT if rtl => VK_RIGHT,
        VK_RIGHT if rtl => VK_LEFT,
        _ => k,
    }
}

/// Screen rectangle `r` in the coordinates of a window (or DC) whose (0, 0) is at screen point `origin`: a mirrored
/// one counts x leftwards from there, as ClientToScreen of its (0, 0) is its right edge.
pub fn screen_to_local(r: RECT, origin: POINT, mirrored: bool) -> RECT {
    let (top, bottom) = (r.top - origin.y, r.bottom - origin.y);
    if mirrored {
        RECT {
            left: origin.x - r.right,
            top,
            right: origin.x - r.left,
            bottom,
        }
    } else {
        RECT {
            left: r.left - origin.x,
            top,
            right: r.right - origin.x,
            bottom,
        }
    }
}

/// The window lays out right to left (WS_EX_LAYOUTRTL, set or inherited).
pub fn mirrored(hwnd: HWND) -> bool {
    unsafe { GetWindowLongW(hwnd, GWL_EXSTYLE) as u32 & WS_EX_LAYOUTRTL.0 != 0 }
}

#[cfg(test)]
mod tests {
    use rexplorer_core::i18n::Table;
    use windows::Win32::Foundation::COLORREF;
    use windows::Win32::Graphics::Gdi::*;
    use windows::Win32::UI::Input::KeyboardAndMouse::{VK_DOWN, VK_HOME};
    use windows::core::w;

    use super::*;

    /// The hidden right-to-left test language (crates/core/tests/lang/xr.ini), never shipped.
    fn test_language_rtl() -> bool {
        Table::load(
            &std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../core/tests"),
            "xr",
        )
        .rtl()
    }

    #[test]
    fn rtl_language_swaps_left_and_right() {
        let rtl = test_language_rtl();
        assert!(rtl);
        assert_eq!(
            (swap_arrow(VK_LEFT, rtl), swap_arrow(VK_RIGHT, rtl)),
            (VK_RIGHT, VK_LEFT)
        );
        assert_eq!(
            (swap_arrow(VK_HOME, rtl), swap_arrow(VK_DOWN, rtl)),
            (VK_HOME, VK_DOWN)
        );
        assert_eq!(
            (swap_arrow(VK_LEFT, false), swap_arrow(VK_RIGHT, false)),
            (VK_LEFT, VK_RIGHT),
            "left to right: untouched"
        );
    }

    #[test]
    fn rtl_language_turns_direction_glyphs() {
        let rtl = test_language_rtl();
        assert_eq!(
            (mirror_glyph('\u{E72B}', rtl), mirror_glyph('\u{E72A}', rtl)),
            ('\u{E72A}', '\u{E72B}'),
            "Back and Forward"
        );
        assert_eq!(
            (mirror_glyph('\u{E76C}', rtl), mirror_glyph('\u{E76B}', rtl)),
            ('\u{E76B}', '\u{E76C}'),
            "chevrons"
        );
        assert_eq!(
            mirror_glyph('\u{E70D}', rtl),
            '\u{E70D}',
            "a down chevron has no direction"
        );
        assert_eq!(mirror_glyph('\u{E72B}', false), '\u{E72B}');
    }

    #[test]
    fn mirrored_rects_count_from_the_right() {
        let rtl = test_language_rtl();
        // A 100 px card at screen x 210..310 in a window whose client spans screen x 200..600.
        let card = RECT {
            left: 210,
            top: 50,
            right: 310,
            bottom: 90,
        };
        assert_eq!(
            screen_to_local(card, POINT { x: 200, y: 40 }, false),
            RECT {
                left: 10,
                top: 10,
                right: 110,
                bottom: 50
            }
        );
        // Mirrored, the client's (0, 0) is its right edge, screen x 600: the card is 290..390 from there.
        assert_eq!(
            screen_to_local(card, POINT { x: 600, y: 40 }, rtl),
            RECT {
                left: 290,
                top: 10,
                right: 390,
                bottom: 50
            }
        );
        assert_eq!(
            (start_x(&card, false), start_x(&card, rtl)),
            (210, 310),
            "a menu under it starts at its reading start"
        );
    }

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().collect()
    }

    const ARABIC: &str = "\u{645}\u{646} \u{627}\u{644}\u{639}\u{646}\u{627}\u{635}\u{631}"; // "of the items"

    #[test]
    fn a_text_reads_the_way_its_first_letter_does() {
        let first = |s: &str| first_strong_rtl(&wide(s));
        assert_eq!(first(ARABIC), Some(true), "an Arabic letter");
        assert_eq!(
            first("\u{5E7}\u{5D1}\u{5E6}"),
            Some(true),
            "a Hebrew letter"
        );
        assert_eq!(first("Windows (C:)"), Some(false), "a Latin letter");
        assert_eq!(
            first(&format!("6 {ARABIC}")),
            Some(true),
            "a count before Arabic words"
        );
        assert_eq!(
            first(&format!("73.2 GB {ARABIC}")),
            Some(false),
            "a Latin unit comes first"
        );
        assert_eq!(
            first(&format!("\u{663}\u{664} {ARABIC}")),
            Some(true),
            "Arabic-Indic digits are not strong"
        );
        assert_eq!(first("12.5 (3) - 4%"), None, "digits and punctuation only");
        assert_eq!(first(""), None);
    }

    #[test]
    fn rtl_reading_goes_on_where_the_dc_reads_the_other_way() {
        let f = DT_SINGLELINE;
        assert_eq!(
            reading_flags(f, false, false),
            f,
            "plain DC, left to right wanted"
        );
        assert_eq!(
            reading_flags(f, true, false),
            f | DT_RTLREADING,
            "plain DC, right to left wanted"
        );
        assert_eq!(
            reading_flags(f, true, true),
            f,
            "a mirrored DC reads right to left by itself"
        );
        assert_eq!(
            reading_flags(f, false, true),
            f | DT_RTLREADING,
            "mirrored DC, left to right wanted"
        );
    }

    /// Ink runs (first column, width) of white `s` drawn in 32 px Segoe UI on a black 400 x 60 DIB, plain or
    /// mirrored; runs are apart by more than 5 empty columns. The columns are the bitmap's memory, which is what
    /// the screen shows: a mirrored buffer reaches a mirrored window unflipped (`match_dc`).
    fn ink_runs(mirrored: bool, flags: DRAW_TEXT_FORMAT, s: &str) -> Vec<(i32, i32)> {
        let (w, h) = (400, 60);
        unsafe {
            let (bmp, bits) = crate::views::dib(w, h).unwrap();
            let dc = CreateCompatibleDC(None);
            let old = SelectObject(dc, bmp.into());
            if mirrored {
                SetLayout(dc, LAYOUT_RTL);
            }
            let _ = PatBlt(dc, 0, 0, w, h, BLACKNESS);
            let font = CreateFontW(
                -32,
                0,
                0,
                0,
                FW_NORMAL.0 as i32,
                0,
                0,
                0,
                DEFAULT_CHARSET,
                FONT_OUTPUT_PRECISION(0),
                FONT_CLIP_PRECISION(0),
                ANTIALIASED_QUALITY,
                0,
                w!("Segoe UI"),
            );
            let old_font = SelectObject(dc, font.into());
            SetBkMode(dc, TRANSPARENT);
            SetTextColor(dc, COLORREF(0x00FF_FFFF));
            let mut t = wide(s);
            let mut r = RECT {
                left: 20,
                top: 0,
                right: w - 20,
                bottom: h,
            };
            DrawTextW(
                dc,
                &mut t,
                &mut r,
                flags | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX,
            );
            let _ = GdiFlush();
            let px = std::slice::from_raw_parts(bits as *const u32, (w * h) as usize);
            let ink = |x: i32| {
                (0..h)
                    .any(|y| px[(y * w + x) as usize].to_le_bytes()[..3].iter().any(|&b| b > 0x60))
            };
            let mut runs: Vec<(i32, i32)> = Vec::new();
            for x in (0..w).filter(|&x| ink(x)) {
                match runs.last_mut() {
                    Some((start, width)) if x - (*start + *width) <= 5 => *width = x - *start + 1,
                    _ => runs.push((x, 1)),
                }
            }
            SelectObject(dc, old_font);
            SelectObject(dc, old);
            let _ = DeleteObject(font.into());
            let _ = DeleteObject(bmp.into());
            let _ = DeleteDC(dc);
            runs
        }
    }

    /// The status bar's "6 من العناصر" (#131 review): on either DC, read right to left, the count is at the right.
    #[test]
    fn a_count_before_arabic_words_is_drawn_at_the_right() {
        let digit = ink_runs(false, DRAW_TEXT_FORMAT(0), "6");
        assert_eq!(digit.len(), 1, "{digit:?}");
        let is_digit =
            |run: Option<&(i32, i32)>| run.is_some_and(|r| (r.1 - digit[0].1).abs() <= 2);
        let s = format!("6 {ARABIC}");
        // Which end the digit lands at: (left, right).
        let side = |mirrored: bool, flags: DRAW_TEXT_FORMAT| {
            let runs = ink_runs(mirrored, flags, &s);
            assert!(runs.len() >= 2, "mirrored {mirrored}, {flags:?}: {runs:?}");
            ((is_digit(runs.first()), is_digit(runs.last())), runs)
        };
        // How GDI behaves: a mirrored DC reads right to left, and DT_RTLREADING there turns it back.
        let (left, right) = ((true, false), (false, true));
        for (mirrored, flags, want) in [
            (false, DRAW_TEXT_FORMAT(0), left),
            (false, DT_RTLREADING, right),
            (true, DRAW_TEXT_FORMAT(0), right),
            (true, DT_RTLREADING, left),
        ] {
            let (got, runs) = side(mirrored, flags);
            assert_eq!(
                got, want,
                "mirrored {mirrored}, {flags:?}: digit {digit:?}, runs {runs:?}"
            );
        }
        let want_rtl = first_strong_rtl(&wide(&s)).unwrap_or(true);
        for mirrored in [false, true] {
            let (got, runs) = side(
                mirrored,
                reading_flags(DRAW_TEXT_FORMAT(0), want_rtl, mirrored),
            );
            assert_eq!(
                got, right,
                "mirrored {mirrored}: the count starts the sentence at the right; runs {runs:?}"
            );
        }
    }
}

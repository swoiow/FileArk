//! A native font chooser edits only the current resolved theme's font fields.
//! System-following mode still identifies the concrete light/dark theme first.
use rexplorer_core::i18n::{tr, trf};
use windows::Win32::Graphics::Gdi::LOGFONTW;
use windows::Win32::UI::Controls::Dialogs::*;

use crate::*;

pub(crate) unsafe fn edit(owner: HWND, app: *mut App) -> bool {
    let name = (*app).profile.theme.clone();
    let resolved =
        settings::resolve_theme_name(&name, rexplorer_core::import_explorer::apps_use_dark());
    let previous = Settings::load().theme(resolved).clone();
    let scope = trf("dlg.font.scope", &[("theme", &previous.name)]);
    if MessageBoxW(
        Some(owner),
        &HSTRING::from(scope),
        &HSTRING::from(tr("dlg.font.title")),
        MB_OKCANCEL | MB_ICONINFORMATION | rtl::message_box(),
    ) != IDOK
    {
        return false;
    }
    let dpi = GetDpiForWindow(owner).max(96) as i32;
    let mut font = LOGFONTW {
        lfHeight: -((previous.font_size * dpi + 36) / 72),
        ..Default::default()
    };
    for (slot, unit) in font.lfFaceName.iter_mut().take(31).zip(previous.font.encode_utf16()) {
        *slot = unit;
    }
    let mut dialog = CHOOSEFONTW {
        lStructSize: size_of::<CHOOSEFONTW>() as u32,
        hwndOwner: owner,
        lpLogFont: &mut font,
        iPointSize: previous.font_size * 10,
        Flags: CF_SCREENFONTS
            | CF_INITTOLOGFONTSTRUCT
            | CF_FORCEFONTEXIST
            | CF_LIMITSIZE
            | CF_NOSTYLESEL
            | CF_NOSCRIPTSEL,
        nSizeMin: 6,
        nSizeMax: 72,
        ..Default::default()
    };
    if !ChooseFontW(&mut dialog).as_bool() {
        return false;
    }
    let end = font.lfFaceName.iter().position(|&c| c == 0).unwrap_or(font.lfFaceName.len());
    let family = String::from_utf16_lossy(&font.lfFaceName[..end]);
    let size = ((dialog.iPointSize + 5) / 10).clamp(6, 72);
    match settings::edit_theme_font(&settings::dir(), &previous, &family, size) {
        Ok(()) => {
            ui::refresh_theme(app);
            true
        }
        Err(e) => {
            message(owner, &e.to_string());
            false
        }
    }
}

//! `[keys]` in settings.ini: `cmd.new_tab=Ctrl+Y` replaces that command's default accelerators.

use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::{
    ACCEL,
    ACCEL_VIRT_FLAGS,
    FALT,
    FCONTROL,
    FSHIFT,
    FVIRTKEY,
};

use crate::*;

/// The commands a `[keys]` line can name.
const NAMES: [(&str, u16); 59] = [
    ("cmd.back", CMD_BACK),
    ("cmd.forward", CMD_FORWARD),
    ("cmd.up", CMD_UP),
    ("cmd.refresh", CMD_REFRESH),
    ("cmd.address", CMD_ADDRESS),
    ("cmd.address_history", CMD_ADDRESS_HISTORY),
    ("cmd.explorer", CMD_EXPLORER),
    ("cmd.enter", CMD_ENTER),
    ("cmd.escape", CMD_ESCAPE),
    ("cmd.properties", CMD_PROPERTIES),
    ("cmd.new_tab", CMD_NEW_TAB),
    ("cmd.close_tab", CMD_CLOSE_TAB),
    ("cmd.next_tab", CMD_NEXT_TAB),
    ("cmd.prev_tab", CMD_PREV_TAB),
    ("cmd.palette", CMD_PALETTE),
    ("cmd.terminal", CMD_TERMINAL),
    ("cmd.toggle_sidebar", CMD_TOGGLE_SIDEBAR),
    ("cmd.toggle_preview", CMD_TOGGLE_PREVIEW),
    ("cmd.toggle_details", CMD_TOGGLE_DETAILS),
    ("cmd.search", CMD_SEARCH),
    ("cmd.pin", CMD_PIN),
    ("cmd.view_details", CMD_VIEW1),
    ("cmd.view_icons", CMD_VIEW1 + 1),
    ("cmd.view_thumbnails", CMD_VIEW1 + 2),
    ("cmd.view_extra_large", CMD_VIEW_XL),
    ("cmd.view_medium", CMD_VIEW_MEDIUM),
    ("cmd.view_small", CMD_VIEW_SMALL),
    ("cmd.view_list", CMD_VIEW_LIST),
    ("cmd.view_tiles", CMD_VIEW_TILES),
    ("cmd.view_content", CMD_VIEW_CONTENT),
    ("cmd.auto_view", CMD_AUTO_VIEW),
    ("cmd.view_settings", CMD_VIEW_SETTINGS),
    ("cmd.new_folder", CMD_NEW_FOLDER),
    ("cmd.open_tab", CMD_OPEN_TAB),
    ("cmd.fullscreen", CMD_FULLSCREEN),
    ("cmd.invert_selection", CMD_INVERT),
    ("cmd.next_pane", CMD_FOCUS_NEXT),
    ("cmd.prev_pane", CMD_FOCUS_PREV),
    ("cmd.new_window", CMD_NEW_WINDOW),
    ("cmd.undo", CMD_UNDO),
    ("cmd.redo", CMD_REDO),
    ("cmd.copy_path", CMD_COPY_PATH),
    ("cmd.fit_columns", CMD_FIT_COLUMNS),
    ("cmd.paste_shortcut", CMD_PASTE_SHORTCUT),
    ("cmd.run_as_admin", CMD_RUN_AS),
    ("cmd.rename_several", CMD_RENAME_SEVERAL),
    ("cmd.copy_sha256", CMD_COPY_SHA256),
    ("cmd.dual_pane", CMD_DUAL_PANE),
    ("cmd.swap_panes", CMD_SWAP_PANES),
    ("cmd.copy_to_other", CMD_COPY_TO_OTHER),
    ("cmd.move_to_other", CMD_MOVE_TO_OTHER),
    ("cmd.focus_other_pane", CMD_FOCUS_OTHER_PANE),
    ("cmd.tags", CMD_TAGS),
    ("cmd.remove_tags", CMD_REMOVE_TAGS),
    ("cmd.compare", CMD_COMPARE),
    ("cmd.sync", CMD_SYNC),
    ("cmd.differences_only", CMD_DIFFERENCES_ONLY),
    ("cmd.compare_content", CMD_COMPARE_CONTENT),
    ("cmd.widen_pane", CMD_WIDEN_PANE),
];

/// `Ctrl+Shift+X`, `F5`, `Alt+Left`: (modifier flags, virtual key); None when it is not one of those.
fn parse_chord(s: &str) -> Option<(u8, VIRTUAL_KEY)> {
    let mut flags = 0;
    let mut parts = s.split('+').map(str::trim).peekable();
    let mut key = None;
    while let Some(p) = parts.next() {
        let lower = p.to_ascii_lowercase();
        if parts.peek().is_some() {
            flags |= match lower.as_str() {
                "ctrl" | "control" => FCONTROL.0,
                "alt" => FALT.0,
                "shift" => FSHIFT.0,
                _ => return None,
            };
        } else {
            key = Some(match lower.as_str() {
                "left" => VK_LEFT,
                "right" => VK_RIGHT,
                "up" => VK_UP,
                "down" => VK_DOWN,
                "enter" | "return" => VK_RETURN,
                "esc" | "escape" => VK_ESCAPE,
                "tab" => VK_TAB,
                "space" => VK_SPACE,
                "backspace" => VK_BACK,
                "delete" | "del" => VK_DELETE,
                "insert" => VK_INSERT,
                "home" => VK_HOME,
                "end" => VK_END,
                "pageup" => VK_PRIOR,
                "pagedown" => VK_NEXT,
                k if k.len() >= 2
                    && k.starts_with('f')
                    && k[1..].parse::<u16>().is_ok_and(|n| (1..=24).contains(&n)) =>
                {
                    VIRTUAL_KEY(VK_F1.0 + k[1..].parse::<u16>().ok()? - 1)
                }
                // A character key needs Ctrl or Alt: bare (or shifted) it would eat typing in the address bar and the list.
                _ if flags & (FCONTROL.0 | FALT.0) == 0 => return None,
                "`" => VK_OEM_3,
                k if k.len() == 1 && k.as_bytes()[0].is_ascii_alphanumeric() => {
                    VIRTUAL_KEY(k.as_bytes()[0].to_ascii_uppercase() as u16)
                }
                _ => return None,
            });
        }
    }
    key.map(|k| (flags, k))
}

/// The default table with each overridden command's accelerators replaced by its valid `Ctrl+X[, Alt+Y]` entries;
/// a command whose entries are all invalid keeps its defaults.
pub fn apply(defaults: &[ACCEL], overrides: &[(String, String)]) -> Vec<ACCEL> {
    let mut table = defaults.to_vec();
    for (name, value) in overrides {
        let Some(&(_, cmd)) = NAMES.iter().find(|(n, _)| n.eq_ignore_ascii_case(name)) else {
            continue;
        };
        let chords: Vec<ACCEL> = value
            .split(',')
            .filter_map(parse_chord)
            .map(|(flags, key)| ACCEL {
                fVirt: ACCEL_VIRT_FLAGS(FVIRTKEY.0 | flags),
                key: key.0,
                cmd,
            })
            .collect();
        if !chords.is_empty() {
            // A user's chord wins over another command's default.
            table.retain(|a| {
                a.cmd != cmd && !chords.iter().any(|c| c.fVirt == a.fVirt && c.key == a.key)
            });
            table.extend(chords);
        }
    }
    table
}

#[cfg(test)]
#[path = "keys_tests.rs"]
mod tests;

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
pub(crate) const NAMES: [(&str, u16); 61] = [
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
    ("cmd.column_browser", CMD_COLUMN_BROWSER),
    ("cmd.settings", CMD_SETTINGS),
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
pub(crate) fn parse_chord(s: &str) -> Option<(u8, VIRTUAL_KEY)> {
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
                "add" => VK_ADD,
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

/// Chords no `[keys]` line may assign, the single authority the editor and
/// runtime both check: system chords (dead or window-closing), the list's
/// fixed keys (copy/cut/paste/select-all, rename, delete, back), the fixed
/// Ctrl+1…9 tab chords, and bare or Shift-only navigation/editing keys, whose
/// assignment would silently eat list navigation, selection or typing.
pub(crate) fn reserved(flags: u8, vk: VIRTUAL_KEY) -> Option<&'static str> {
    let (ctrl, alt, shift) = (FCONTROL.0, FALT.0, FSHIFT.0);
    let system = matches!(
        (flags, vk),
        (f, VK_F4) | (f, VK_TAB) | (f, VK_ESCAPE) | (f, VK_SPACE) if f == alt
    ) || (flags == ctrl && vk == VK_ESCAPE)
        || (flags == ctrl | shift && vk == VK_ESCAPE)
        || (flags == ctrl | alt && vk == VK_DELETE)
        || (flags == 0 && vk == VK_F10)
        || (flags == shift && vk == VK_F10);
    if system {
        return Some("system");
    }
    // list::on_key fires these regardless of Ctrl/Shift (copy excepted), and
    // Ctrl+1…9 always switch tabs, so an accelerator on any of them would
    // shadow a fixed action instead of replacing a default.
    let fixed = matches!(vk, VK_BACK | VK_DELETE) && flags & alt == 0
        || vk == VK_F2 && flags & (alt | shift) == 0
        || flags == ctrl && matches!(vk, VK_C | VK_X | VK_V | VK_A)
        || flags == ctrl | shift && matches!(vk, VK_X | VK_V | VK_A)
        || flags == ctrl && vk == VK_INSERT
        || flags == shift && vk == VK_INSERT
        || flags == ctrl && (VK_1.0..=VK_9.0).contains(&vk.0);
    if fixed {
        return Some("fixed");
    }
    if flags & (ctrl | alt) == 0
        && matches!(
            vk,
            VK_LEFT
                | VK_RIGHT
                | VK_UP
                | VK_DOWN
                | VK_HOME
                | VK_END
                | VK_PRIOR
                | VK_NEXT
                | VK_SPACE
                | VK_INSERT
        )
    {
        return Some("navigation");
    }
    None
}

/// The default table with each validly overridden command's accelerators
/// replaced by its `Ctrl+X[, Alt+Y]` entries. An override is atomic: one
/// unparsable, reserved or repeated chord, a second differing line for the
/// same command, a chord another override also claims, or a chord that is
/// still another command's default rejects the whole override and that
/// command keeps its defaults — no entry silently shades another, whatever
/// the line order. A default chord its owner validly moves off is free to
/// take, so swaps the editor accepts stay effective. The file itself is
/// never rewritten here; a rejected hand edit stays for its author to fix.
pub fn apply(defaults: &[ACCEL], overrides: &[(String, String)]) -> Vec<ACCEL> {
    type Chords = Vec<(u8, u16)>;
    // Candidates in first-appearance order; a differing repeat poisons its
    // command (None), an identical repeat is the same candidate restated.
    let mut candidates: Vec<(u16, Option<Chords>)> = Vec::new();
    for (name, value) in overrides {
        let Some(&(_, cmd)) = NAMES.iter().find(|(n, _)| n.eq_ignore_ascii_case(name)) else {
            continue;
        };
        let parsed: Option<Chords> = if value.trim().is_empty() {
            Some(Vec::new())
        } else {
            value
                .split(',')
                .map(|chord| parse_chord(chord).map(|(flags, key)| (flags, key.0)))
                .collect()
        };
        // Restating the same chords in another order is not a conflict.
        let same = |a: &Option<Chords>, b: &Option<Chords>| match (a, b) {
            (Some(a), Some(b)) => a.len() == b.len() && a.iter().all(|chord| b.contains(chord)),
            _ => a == b,
        };
        match candidates.iter_mut().find(|(c, _)| *c == cmd) {
            Some((_, slot)) if !same(slot, &parsed) => *slot = None,
            Some(_) => {}
            None => candidates.push((cmd, parsed)),
        }
    }
    // Intrinsically illegal overrides never reach the conflict rounds, so
    // they cannot drag a valid claimant of the same chord down with them.
    let mut live: Vec<(u16, Chords)> = candidates
        .into_iter()
        .filter_map(|(cmd, chords)| {
            let chords = chords?;
            let legal = !chords.is_empty()
                && chords.iter().enumerate().all(|(i, &(flags, key))| {
                    reserved(flags, VIRTUAL_KEY(key)).is_none()
                        && !chords[..i].contains(&(flags, key))
                });
            legal.then_some((cmd, chords))
        })
        .collect();
    // Reject to a fixed point: a rejected command's defaults return, which
    // can in turn block a claimant of one of those chords. Each round reads
    // one snapshot, so both claimants of a duplicated chord fall together.
    loop {
        let reject: Vec<u16> = live
            .iter()
            .filter(|(cmd, chords)| {
                chords.iter().any(|chord| {
                    live.iter().any(|(other, theirs)| other != cmd && theirs.contains(chord))
                        || defaults.iter().any(|a| {
                            a.cmd != *cmd
                                && !live.iter().any(|(owner, _)| *owner == a.cmd)
                                && a.fVirt.0 == FVIRTKEY.0 | chord.0
                                && a.key == chord.1
                        })
                })
            })
            .map(|(cmd, _)| *cmd)
            .collect();
        if reject.is_empty() {
            break;
        }
        live.retain(|(cmd, _)| !reject.contains(cmd));
    }
    let mut table: Vec<ACCEL> = defaults
        .iter()
        .filter(|a| !live.iter().any(|(cmd, _)| *cmd == a.cmd))
        .copied()
        .collect();
    for (cmd, chords) in live {
        table.extend(chords.into_iter().map(|(flags, key)| ACCEL {
            fVirt: ACCEL_VIRT_FLAGS(FVIRTKEY.0 | flags),
            key,
            cmd,
        }));
    }
    table
}

#[cfg(test)]
#[path = "keys_tests.rs"]
mod tests;

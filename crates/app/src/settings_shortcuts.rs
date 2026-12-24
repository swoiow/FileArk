//! Explicit shortcut transaction. The existing accelerator resolver owns
//! command IDs and chord parsing; this UI edits only the [keys] overrides.
use std::sync::Once;

use fm_core::i18n::tr;
use windows::Win32::Foundation::COLORREF;
use windows::Win32::Graphics::Gdi::{CreateSolidBrush, HBRUSH, SetBkColor, SetTextColor};

use crate::*;

const LIST: usize = 501;
const EDIT: usize = 502;
const RESET: usize = 503;
const STYLE: WINDOW_STYLE =
    WINDOW_STYLE(WS_POPUP.0 | WS_CAPTION.0 | WS_SYSMENU.0 | WS_THICKFRAME.0 | WS_CLIPCHILDREN.0);

fn value_for(overrides: &[(String, String)], name: &str) -> String {
    overrides
        .iter()
        .rev()
        .find(|(key, _)| key.eq_ignore_ascii_case(name))
        .map(|(_, value)| value.clone())
        .unwrap_or_default()
}

fn replace(overrides: &mut Vec<(String, String)>, name: &str, value: &str) {
    overrides.retain(|(key, _)| !key.eq_ignore_ascii_case(name));
    if !value.trim().is_empty() {
        overrides.push((name.into(), value.trim().into()));
    }
}

/// Only changed commands are validated, so a hand-edited unknown/invalid legacy
/// setting is never silently erased. Use the same parser, reserved-chord
/// authority and effective table as runtime.
fn validate(
    old: &[(String, String)],
    draft: &[(String, String)],
) -> std::result::Result<(), String> {
    for &(name, cmd) in &keys::NAMES {
        let value = value_for(draft, name);
        if value == value_for(old, name) || value.trim().is_empty() {
            continue;
        }
        let mut seen = Vec::new();
        let others: Vec<_> =
            draft.iter().filter(|(k, _)| !k.eq_ignore_ascii_case(name)).cloned().collect();
        let table = accels(&others);
        for chord in value.split(',') {
            let Some((flags, vk)) = keys::parse_chord(chord) else {
                return Err(format!("{name}: {chord}"));
            };
            if seen.contains(&(flags, vk.0)) {
                return Err(format!("{name}: {chord}"));
            }
            seen.push((flags, vk.0));
            if let Some(kind) = keys::reserved(flags, vk) {
                return Err(format!("{name}: {chord} / {kind}"));
            }
            // Runtime drops every claimant of a duplicated chord, so a chord
            // two legacy lines already claim is absent from the effective
            // table below yet still cannot be taken here: accepting it would
            // save a binding runtime then rejects with the legacy pair.
            let claimants = keys::NAMES
                .iter()
                .filter(|(other, _)| !other.eq_ignore_ascii_case(name))
                .filter(|(other, _)| {
                    draft.iter().any(|(key, value)| {
                        key.eq_ignore_ascii_case(other)
                            && value
                                .split(',')
                                .filter_map(keys::parse_chord)
                                .any(|(f, k)| f == flags && k == vk)
                    })
                })
                .count();
            if claimants >= 2 {
                return Err(format!("{name}: {chord} / duplicate"));
            }
            if let Some(a) = table
                .iter()
                .find(|a| a.cmd != cmd && a.key == vk.0 && a.fVirt.0 == flags | FVIRTKEY.0)
            {
                let other = keys::NAMES
                    .iter()
                    .find(|(_, id)| *id == a.cmd)
                    .map_or("Ctrl+1…9", |(key, _)| *key);
                return Err(format!("{name}: {chord} / {other}"));
            }
        }
    }
    Ok(())
}

fn display_chord(a: &ACCEL) -> String {
    let mut out = String::new();
    for (flag, prefix) in [(FCONTROL.0, "Ctrl+"), (FALT.0, "Alt+"), (FSHIFT.0, "Shift+")] {
        if a.fVirt.0 & flag != 0 {
            out.push_str(prefix);
        }
    }
    let key = VIRTUAL_KEY(a.key);
    let label = match key {
        VK_LEFT => "Left",
        VK_RIGHT => "Right",
        VK_UP => "Up",
        VK_DOWN => "Down",
        VK_RETURN => "Enter",
        VK_ESCAPE => "Esc",
        VK_TAB => "Tab",
        VK_SPACE => "Space",
        VK_BACK => "Backspace",
        VK_DELETE => "Delete",
        VK_INSERT => "Insert",
        VK_HOME => "Home",
        VK_END => "End",
        VK_PRIOR => "PageUp",
        VK_NEXT => "PageDown",
        VK_ADD => "Add",
        VK_OEM_3 => "`",
        _ => {
            if (VK_F1.0..=VK_F24.0).contains(&key.0) {
                out.push_str(&format!("F{}", key.0 - VK_F1.0 + 1));
            } else if let Some(c) = char::from_u32(key.0 as u32) {
                out.push(c);
            }
            return out;
        }
    };
    out.push_str(label);
    out
}

struct State {
    scale: crate::layout::DpiScale,
    theme: Theme,
    font: HFONT,
    brush: HBRUSH,
    field: HBRUSH,
    base: Vec<(String, String)>,
    draft: Vec<(String, String)>,
    current: usize,
    updating: bool,
    done: bool,
    laying_out: bool,
    scroll: crate::fit::Scroll,
    controls: [HWND; 7],
}

unsafe fn set_text(hwnd: HWND, value: &str) {
    let _ = SetWindowTextW(hwnd, &HSTRING::from(value));
}
unsafe fn read_text(hwnd: HWND) -> String {
    let mut text = vec![0u16; GetWindowTextLengthW(hwnd).clamp(0, 512) as usize + 1];
    let n = GetWindowTextW(hwnd, &mut text).max(0) as usize;
    String::from_utf16_lossy(&text[..n])
}

unsafe fn load_current(st: *mut State) {
    let (edit, summary, value, actual) = {
        let s = &*st;
        let (name, cmd) = keys::NAMES[s.current];
        let value = value_for(&s.draft, name);
        let actual = accels(&s.draft)
            .iter()
            .filter(|a| a.cmd == cmd)
            .map(display_chord)
            .collect::<Vec<_>>()
            .join(", ");
        (s.controls[3], s.controls[2], value, actual)
    };
    (*st).updating = true;
    set_text(edit, &value);
    set_text(
        summary,
        &format!("{}: {}", tr("dlg.keys.effective"), actual),
    );
    (*st).updating = false;
}

unsafe fn form_metrics(hwnd: HWND) -> (i32, i32, i32) {
    let dpi = GetDpiForWindow(hwnd).max(96);
    let line = theme::line(dpi);
    let font = theme::font_em();
    let s = crate::layout::spacing(
        0,
        font,
        (line * 96 / dpi as i32).max(1),
        crate::layout::Density::Balanced,
    );
    let px = |n: i32| ((n * dpi as i32 + 48) / 96).max(1);
    // Preserve the form-control role: changing file row density must not
    // shrink the native fields and action buttons of the shortcuts editor.
    let control_pad = (7.0 * crate::layout::effective_font(font) / 13.0).round() as i32;
    let control_height = s.line.max(s.nav_icon) + 2 * control_pad + 2;
    (
        px(4 * s.unit),
        px(2 * s.unit),
        px(control_height).max(line + px(6)),
    )
}

unsafe fn place(hwnd: HWND, controls: [HWND; 7], scroll: crate::fit::Scroll) {
    let mut r = RECT::default();
    let _ = GetClientRect(hwnd, &mut r);
    let (pad, gap, row) = form_metrics(hwnd);
    let width = (r.right - 2 * pad).max(12 * row);
    let height = r.bottom.max(10 * row + 4 * pad);
    let list_h = (height - 8 * row - 3 * pad).max(2 * row);
    let y = 2 * pad + 2 * row + list_h;
    let button = (width - gap).max(2) / 2;
    let bounds = [
        (pad, pad, width, 2 * row),
        (pad, pad + 2 * row, width, list_h),
        (pad, y, width, 2 * row),
        (pad, y + 2 * row, width, row),
        (pad, y + 3 * row, width, row),
        (pad, y + 4 * row + gap, button, row),
        (pad + button + gap, y + 4 * row + gap, button, row),
    ];
    for (&h, (x, y, w, hgt)) in controls.iter().zip(bounds) {
        let _ = MoveWindow(h, x - scroll.x, y - scroll.y, w, hgt, true);
    }
}

unsafe fn fit(hwnd: HWND, st: *mut State) {
    if (*st).laying_out {
        return;
    }
    (*st).laying_out = true;
    let (pad, _, row) = form_metrics(hwnd);
    let mut scroll = (*st).scroll;
    scroll.fit(hwnd, (12 * row + 2 * pad, 10 * row + 4 * pad));
    (*st).scroll = scroll;
    place(hwnd, (*st).controls, scroll);
    (*st).laying_out = false;
}

unsafe fn commit(hwnd: HWND, st: *mut State) -> bool {
    let (base, draft) = {
        let s = &*st;
        (s.base.clone(), s.draft.clone())
    };
    if let Err(detail) = validate(&base, &draft) {
        message(hwnd, &format!("{}\n{detail}", tr("dlg.keys.invalid")));
        return false;
    }
    let changed: Vec<_> = keys::NAMES
        .iter()
        .filter_map(|(name, _)| {
            let value = value_for(&draft, name);
            (value != value_for(&base, name)).then_some((*name, value))
        })
        .collect();
    let edits: Vec<_> = changed
        .iter()
        .map(|(name, value)| ("keys", *name, (!value.is_empty()).then_some(value.as_str())))
        .collect();
    // Compare the snapshot and apply changes in one transaction. No modal
    // error UI can pump messages while the cross-process mutex is held.
    let saved = (|| -> std::result::Result<(), String> {
        let dir = settings::dir();
        let _transaction = settings::transaction(&dir).map_err(|e| e.to_string())?;
        if Settings::load().keys != base {
            return Err(tr("dlg.keys.changed").to_string());
        }
        settings::edit_keys(&dir, &edits).map_err(|e| e.to_string())
    })();
    if let Err(e) = saved {
        message(hwnd, &e);
        return false;
    }
    true
}

unsafe extern "system" fn proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if msg == WM_NCCREATE {
        let cs = &*(lparam.0 as *const CREATESTRUCTW);
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, cs.lpCreateParams as isize);
        return LRESULT(1);
    }
    let p = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut State;
    if p.is_null() {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    let st = p;
    match msg {
        WM_SIZE => {
            if !(*st).controls[0].0.is_null() {
                fit(hwnd, st);
            }
            LRESULT(0)
        }
        WM_VSCROLL | WM_HSCROLL | WM_MOUSEWHEEL => {
            let mut scroll = (*st).scroll;
            if scroll.on_message(hwnd, msg, wparam, form_metrics(hwnd).2) {
                (*st).scroll = scroll;
                place(hwnd, (*st).controls, scroll);
            }
            LRESULT(0)
        }
        0x0400 => LRESULT((0x534b << 16) | IDOK.0 as isize),
        WM_DPICHANGED | WM_SETTINGCHANGE => {
            let Some(scale) = theme::scale_event(&mut (*st).scale, hwnd, msg, wparam) else {
                return DefWindowProcW(hwnd, msg, wparam, lparam);
            };
            let dpi = scale.raw();
            let rect = theme::scale_rect(hwnd, msg, lparam);
            let old = (*st).font;
            let t = (*st).theme.clone();
            (*st).font = theme::ui_font(&t, dpi);
            for h in (*st).controls {
                SendMessageW(
                    h,
                    WM_SETFONT,
                    Some(WPARAM((*st).font.0 as usize)),
                    Some(LPARAM(1)),
                );
            }
            let _ = DeleteObject(old.into());
            theme::apply_scale_rect(hwnd, crate::fit::inside(rect, crate::fit::work_area(&rect)));
            LRESULT(0)
        }
        WM_CTLCOLORSTATIC | WM_CTLCOLORLISTBOX | WM_CTLCOLOREDIT => {
            let dc = HDC(wparam.0 as *mut c_void);
            let field = msg != WM_CTLCOLORSTATIC;
            SetTextColor(dc, COLORREF((*st).theme.text));
            SetBkColor(dc, COLORREF((*st).theme.surface));
            LRESULT(if field { (*st).field.0 } else { (*st).brush.0 } as isize)
        }
        WM_ERASEBKGND => {
            let dc = HDC(wparam.0 as *mut c_void);
            let mut r = RECT::default();
            let _ = GetClientRect(hwnd, &mut r);
            let _ = windows::Win32::Graphics::Gdi::FillRect(dc, &r, (*st).brush);
            LRESULT(1)
        }
        WM_COMMAND => {
            let id = wparam.0 & 0xffff;
            let code = (wparam.0 >> 16) as u32;
            match id {
                LIST if code == LBN_SELCHANGE => {
                    let i = SendMessageW((*st).controls[1], LB_GETCURSEL, None, None).0;
                    if i >= 0 && (i as usize) < keys::NAMES.len() {
                        (*st).current = i as usize;
                        load_current(st);
                    }
                }
                EDIT if code == EN_CHANGE && !(*st).updating => {
                    let v = read_text((*st).controls[3]);
                    replace(&mut (*st).draft, keys::NAMES[(*st).current].0, &v);
                    let actual = accels(&(*st).draft)
                        .iter()
                        .filter(|a| a.cmd == keys::NAMES[(*st).current].1)
                        .map(display_chord)
                        .collect::<Vec<_>>()
                        .join(", ");
                    set_text(
                        (*st).controls[2],
                        &format!("{}: {}", tr("dlg.keys.effective"), actual),
                    );
                }
                RESET => {
                    replace(&mut (*st).draft, keys::NAMES[(*st).current].0, "");
                    load_current(st);
                }
                i if i == IDOK.0 as usize => {
                    if commit(hwnd, st) {
                        (*st).done = true;
                    }
                }
                i if i == IDCANCEL.0 as usize => (*st).done = true,
                _ => {}
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            (*st).done = true;
            LRESULT(0)
        }
        WM_NCDESTROY => {
            (*st).done = true;
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

pub(crate) unsafe fn edit(owner: HWND, t: &Theme) {
    static REGISTER: Once = Once::new();
    let module = GetModuleHandleW(None).map(Into::<HINSTANCE>::into).unwrap_or_default();
    REGISTER.call_once(|| {
        RegisterClassW(&WNDCLASSW {
            hInstance: module,
            lpszClassName: w!("FileboxShortcutSettings"),
            lpfnWndProc: Some(proc),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            ..Default::default()
        });
    });
    let dpi = GetDpiForWindow(owner).max(96);
    let base = Settings::load().keys;
    let mut st = Box::new(State {
        scale: theme::window_scale(dpi),
        theme: t.clone(),
        font: theme::ui_font(t, dpi),
        brush: CreateSolidBrush(COLORREF(t.surface)),
        field: CreateSolidBrush(COLORREF(t.surface)),
        draft: base.clone(),
        base,
        current: 0,
        updating: true,
        done: false,
        laying_out: false,
        scroll: Default::default(),
        controls: [HWND::default(); 7],
    });
    let mut over = RECT::default();
    let _ = GetWindowRect(owner, &mut over);
    let r = crate::fit::window_rect(
        (520 * dpi as i32 / 96, 480 * dpi as i32 / 96),
        STYLE,
        dpi,
        &over,
    );
    let window = CreateWindowExW(
        crate::rtl::layout(),
        w!("FileboxShortcutSettings"),
        &HSTRING::from(tr("dlg.keys.title")),
        STYLE,
        r.left,
        r.top,
        r.right - r.left,
        r.bottom - r.top,
        Some(owner),
        None,
        Some(module),
        Some((&mut *st as *mut State).cast::<c_void>()),
    );
    if let Ok(hwnd) = window {
        theme::apply_scroll_control(hwnd, t, t.background, false);
        let make = |class: PCWSTR, label: &str, flags: u32, id: usize| -> HWND {
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                class,
                &HSTRING::from(label),
                WINDOW_STYLE(WS_CHILD.0 | WS_VISIBLE.0 | flags),
                0,
                0,
                1,
                1,
                Some(hwnd),
                Some(HMENU(id as *mut c_void)),
                Some(module),
                None,
            )
            .unwrap_or_default()
        };
        st.controls = [
            make(w!("STATIC"), tr("dlg.keys.hint"), 0, 0),
            make(
                w!("LISTBOX"),
                "",
                WS_TABSTOP.0 | WS_VSCROLL.0 | LBS_NOTIFY as u32 | LBS_NOINTEGRALHEIGHT as u32,
                LIST,
            ),
            make(w!("STATIC"), "", 0, 0),
            make(
                w!("EDIT"),
                "",
                WS_TABSTOP.0 | WS_BORDER.0 | ES_AUTOHSCROLL as u32,
                EDIT,
            ),
            make(
                w!("BUTTON"),
                tr("dlg.keys.reset"),
                WS_TABSTOP.0 | BS_PUSHBUTTON as u32,
                RESET,
            ),
            make(
                w!("BUTTON"),
                tr("fo.apply"),
                WS_TABSTOP.0 | BS_DEFPUSHBUTTON as u32,
                IDOK.0 as usize,
            ),
            make(
                w!("BUTTON"),
                tr("fo.cancel"),
                WS_TABSTOP.0 | BS_PUSHBUTTON as u32,
                IDCANCEL.0 as usize,
            ),
        ];
        if st.controls.iter().all(|h| !h.0.is_null()) {
            for h in st.controls {
                SendMessageW(h, WM_SETFONT, Some(WPARAM(st.font.0 as usize)), None);
                theme::apply_control(h, t);
            }
            for (key, _) in keys::NAMES {
                let name = HSTRING::from(key);
                SendMessageW(
                    st.controls[1],
                    LB_ADDSTRING,
                    None,
                    Some(LPARAM(name.as_ptr() as isize)),
                );
            }
            SendMessageW(st.controls[1], LB_SETCURSEL, Some(WPARAM(0)), None);
            SendMessageW(st.controls[3], EM_SETLIMITTEXT, Some(WPARAM(512)), None);
            load_current(&mut *st);
            fit(hwnd, &mut *st);
            let _ = EnableWindow(owner, false);
            let _ = ShowWindow(hwnd, SW_SHOW);
            let _ = SetFocus(Some(st.controls[1]));
            let mut msg = MSG::default();
            while !st.done {
                let got = GetMessageW(&mut msg, None, 0, 0).0;
                if got <= 0 {
                    if got == 0 {
                        PostQuitMessage(msg.wParam.0 as i32);
                    }
                    break;
                }
                if msg.message == WM_KEYDOWN && msg.wParam.0 == VK_ESCAPE.0 as usize {
                    st.done = true;
                } else if !IsDialogMessageW(hwnd, &msg).as_bool() {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
                if msg.message == WM_KEYDOWN {
                    let mut scroll = st.scroll;
                    if scroll.reveal_page(hwnd, GetFocus(), 0, 0) {
                        st.scroll = scroll;
                        place(hwnd, st.controls, scroll);
                    }
                }
            }
            let _ = EnableWindow(owner, true);
        }
        let _ = DestroyWindow(hwnd);
    }
    for brush in [st.brush, st.field] {
        let _ = DeleteObject(brush.into());
    }
    let _ = DeleteObject(st.font.into());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_conflicts_including_fixed_tab_chords_and_keeps_unknowns() {
        let old = vec![("future".into(), "data".into())];
        let mut draft = old.clone();
        replace(&mut draft, "cmd.new_tab", "Ctrl+1");
        assert!(validate(&old, &draft).is_err());
        replace(&mut draft, "cmd.new_tab", "Ctrl+W");
        assert!(validate(&old, &draft).is_err());
        replace(&mut draft, "cmd.new_tab", "F24, F24");
        assert!(validate(&old, &draft).is_err());
        replace(&mut draft, "cmd.new_tab", "F24");
        assert!(validate(&old, &draft).is_ok());
        replace(&mut draft, "cmd.new_tab", "");
        assert_eq!(draft, old);
        // Reserved chords: system, the list's fixed keys, bare navigation.
        for chord in [
            "Alt+F4",
            "Alt+Tab",
            "Alt+Space",
            "Ctrl+Esc",
            "Shift+F10",
            "Ctrl+C",
            "Ctrl+Shift+V",
            "Ctrl+A",
            "F2",
            "Delete",
            "Shift+Delete",
            "Backspace",
            "Left",
            "Shift+Home",
            "Space",
            "Ctrl+9",
        ] {
            replace(&mut draft, "cmd.new_tab", chord);
            assert!(validate(&old, &draft).is_err(), "{chord}");
        }
        // The same keys with a real modifier remain assignable.
        for chord in ["Ctrl+Alt+C", "Ctrl+Left", "Ctrl+Delete"] {
            replace(&mut draft, "cmd.new_tab", chord);
            // Ctrl+Delete is a fixed list key (delete fires under Ctrl too).
            assert_eq!(
                validate(&old, &draft).is_err(),
                chord == "Ctrl+Delete",
                "{chord}"
            );
        }
    }

    #[test]
    fn legacy_lines_are_not_revalidated_or_erased() {
        // A hand-edited reserved line stays untouched while another command
        // is edited; only the changed command is validated.
        let old = vec![("cmd.new_tab".into(), "Delete".into())];
        let mut draft = old.clone();
        replace(&mut draft, "cmd.refresh", "F24");
        assert!(validate(&old, &draft).is_ok());
        assert_eq!(value_for(&draft, "cmd.new_tab"), "Delete");
        // Two legacy lines claiming one chord keep it unassignable here,
        // matching runtime dropping every claimant; a free chord still is.
        let old = vec![("cmd.pin".into(), "F24".into()), ("cmd.tags".into(), "F24".into())];
        let mut draft = old.clone();
        replace(&mut draft, "cmd.new_tab", "F24");
        assert!(validate(&old, &draft).is_err());
        replace(&mut draft, "cmd.new_tab", "F23");
        assert!(validate(&old, &draft).is_ok());
    }
}

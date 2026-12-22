//! "Choose Details": a modal window with a check box for every column a folder offers, the shown ones first. Made
//! like connect.rs's dialogs: one surface card, pill buttons, laid out at the window's DPI grown by the text size, and
//! kept inside the work area (the list takes whatever height is left).

use std::ffi::c_void;
use std::sync::Once;

use rexplorer_core::i18n::tr;
use rexplorer_core::settings::Theme;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DWMWA_BORDER_COLOR,
    DWMWA_CAPTION_COLOR,
    DWMWA_USE_IMMERSIVE_DARK_MODE,
    DwmSetWindowAttribute,
};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::*;
use windows::Win32::UI::HiDpi::{AdjustWindowRectExForDpi, GetDpiForWindow};
use windows::Win32::UI::Input::KeyboardAndMouse::{EnableWindow, SetFocus};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{HSTRING, PCWSTR, w};

use crate::theme;

/// One column of the list: its shell index, title and whether it is checked.
pub(crate) struct Row {
    pub index: u32,
    pub title: String,
    pub checked: bool,
}

const ID_LIST: i32 = 201;
const DM_GETDEFID: u32 = 0x0400; // WM_USER
const DC_HASDEFID: isize = 0x534B;
const STYLE: WINDOW_STYLE =
    WINDOW_STYLE(WS_POPUP.0 | WS_CAPTION.0 | WS_SYSMENU.0 | WS_THICKFRAME.0);

struct State {
    theme: Theme,
    font: HFONT,
    bg: HBRUSH,
    hint: HWND,
    list: HWND,
    ok: HWND,
    cancel: HWND,
    /// The shell index of each list position.
    indices: Vec<u32>,
    /// The shell indices checked at OK.
    result: Option<Vec<u32>>,
    done: bool,
}

type Rc4 = (i32, i32, i32, i32); // x, y, w, h

/// Client size, in 96-DPI pixels, the dialog asks for.
const CLIENT: (i32, i32) = (420, 520);

/// The dialog's DPI: the window's, grown by the Windows text size (every control holds text).
fn dpi_of(h: HWND) -> i32 {
    theme::text_dpi(unsafe { GetDpiForWindow(h) }) as i32
}

/// (hint, list, ok, cancel) for a client area `cw` x `ch`: the list takes the height the hint and the buttons leave.
fn layout(cw: i32, ch: i32, dpi: i32) -> [Rc4; 4] {
    let s = |v: i32| v * dpi / 96;
    let (pad, hint_h, btn_w, btn_h, gap) = (s(16), s(32), s(96), s(32), s(8));
    let by = ch - pad - btn_h;
    let list_y = pad + hint_h + gap;
    [
        (pad, pad, cw - 2 * pad, hint_h),
        (pad, list_y, cw - 2 * pad, (by - gap - list_y).max(s(48))),
        (cw - pad - 2 * btn_w - gap, by, btn_w, btn_h),
        (cw - pad - btn_w, by, btn_w, btn_h),
    ]
}

/// What the dialog changes: the position of Name's row cannot be unchecked, so a change of its check state to
/// unchecked (state image 1) is refused.
fn blocks_uncheck(shell_index: u32, changed: u32, new_state: u32) -> bool {
    shell_index == 0
        && changed & LVIF_STATE.0 != 0
        && (new_state & LVIS_STATEIMAGEMASK.0) >> 12 == 1
}

fn register() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| unsafe {
        let hinst = GetModuleHandleW(None).map(Into::into).unwrap_or_default();
        let wc = WNDCLASSW {
            hInstance: hinst,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            hIcon: LoadIconW(Some(hinst), PCWSTR(std::ptr::without_provenance(1)))
                .unwrap_or_default(),
            lpfnWndProc: Some(wndproc),
            lpszClassName: w!("RexDetails"),
            ..Default::default()
        };
        RegisterClassW(&wc); // ERROR_CLASS_ALREADY_EXISTS is harmless
    });
}

unsafe fn place(hwnd: HWND, st: &State) {
    let mut rc = RECT::default();
    let _ = GetClientRect(hwnd, &mut rc);
    let l = layout(rc.right, rc.bottom, dpi_of(hwnd));
    for (h, r) in [st.hint, st.list, st.ok, st.cancel].into_iter().zip(l) {
        let _ = MoveWindow(h, r.0, r.1, r.2, r.3, true);
    }
    // The only column fills the list, short of its scroll bar.
    SendMessageW(
        st.list,
        LVM_SETCOLUMNWIDTH,
        Some(WPARAM(0)),
        Some(LPARAM(LVSCW_AUTOSIZE_USEHEADER as isize)),
    );
}

unsafe fn create_children(hwnd: HWND, st: &mut State, rows: &[Row]) {
    let hinst = GetModuleHandleW(None).map(Into::into).unwrap_or_default();
    let mk = |class: PCWSTR, text: &HSTRING, style: u32, id: i32| {
        let h = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            class,
            PCWSTR(text.as_ptr()),
            WS_CHILD | WS_VISIBLE | WINDOW_STYLE(style),
            0,
            0,
            0,
            0,
            Some(hwnd),
            Some(HMENU(id as usize as *mut c_void)),
            Some(hinst),
            None,
        )
        .unwrap_or_default();
        SendMessageW(
            h,
            WM_SETFONT,
            Some(WPARAM(st.font.0 as usize)),
            Some(LPARAM(1)),
        );
        h
    };
    // SS_CENTERIMAGE | SS_ENDELLIPSIS: one line.
    st.hint = mk(
        w!("STATIC"),
        &HSTRING::from(tr("dlg.details.hint")),
        0x200 | 0x4000,
        -1,
    );
    st.list = mk(
        w!("SysListView32"),
        &HSTRING::new(),
        WS_TABSTOP.0
            | WS_VSCROLL.0
            | LVS_REPORT
            | LVS_NOCOLUMNHEADER
            | LVS_SINGLESEL
            | LVS_SHOWSELALWAYS,
        ID_LIST,
    );
    let t = &st.theme;
    let ex = LVS_EX_CHECKBOXES | LVS_EX_FULLROWSELECT | LVS_EX_DOUBLEBUFFER;
    SendMessageW(
        st.list,
        LVM_SETEXTENDEDLISTVIEWSTYLE,
        Some(WPARAM(0)),
        Some(LPARAM(ex as isize)),
    );
    // A well in the background color, as the fields of the other dialogs; the control's own theme for the check boxes
    // and scroll bars, except under a contrast theme, which keeps the system's.
    if t.contrast.is_none() {
        theme::apply_control(st.list, t);
    }
    // The system's check boxes keep their size at a larger text size: ours grow with it (and so does their click zone).
    if theme::text_scale() > 100 {
        let checks = crate::ui::check_images(t, dpi_of(st.list));
        let auto = HIMAGELIST(
            SendMessageW(
                st.list,
                LVM_SETIMAGELIST,
                Some(WPARAM(LVSIL_STATE as usize)),
                Some(LPARAM(checks.0)),
            )
            .0,
        );
        if !auto.is_invalid() && auto != checks {
            let _ = ImageList_Destroy(Some(auto));
        }
    }
    for (msg, c) in [
        (LVM_SETBKCOLOR, t.background),
        (LVM_SETTEXTBKCOLOR, t.background),
        (LVM_SETTEXTCOLOR, t.text),
    ] {
        SendMessageW(st.list, msg, Some(WPARAM(0)), Some(LPARAM(c as isize)));
    }
    let _ = rexplorer_core::access::set_name(st.list, tr("dlg.details.title"));
    let col = LVCOLUMNW {
        mask: LVCF_WIDTH,
        cx: 200,
        ..Default::default()
    };
    SendMessageW(
        st.list,
        LVM_INSERTCOLUMNW,
        Some(WPARAM(0)),
        Some(LPARAM(&col as *const _ as isize)),
    );
    for (i, r) in rows.iter().enumerate() {
        let mut text: Vec<u16> = r.title.encode_utf16().chain([0]).collect();
        let item = LVITEMW {
            mask: LVIF_TEXT,
            iItem: i as i32,
            pszText: windows::core::PWSTR(text.as_mut_ptr()),
            ..Default::default()
        };
        SendMessageW(
            st.list,
            LVM_INSERTITEMW,
            None,
            Some(LPARAM(&item as *const _ as isize)),
        );
        // The check state goes in after the insert: the list's check box style gives a new item the unchecked image.
        let check = LVITEMW {
            state: LIST_VIEW_ITEM_STATE_FLAGS((if r.checked { 2 } else { 1 }) << 12),
            stateMask: LVIS_STATEIMAGEMASK,
            ..Default::default()
        };
        SendMessageW(
            st.list,
            LVM_SETITEMSTATE,
            Some(WPARAM(i)),
            Some(LPARAM(&check as *const _ as isize)),
        );
        st.indices.push(r.index);
    }
    let both = LIST_VIEW_ITEM_STATE_FLAGS(LVIS_FOCUSED.0 | LVIS_SELECTED.0);
    let first = LVITEMW {
        state: both,
        stateMask: both,
        ..Default::default()
    };
    SendMessageW(
        st.list,
        LVM_SETITEMSTATE,
        Some(WPARAM(0)),
        Some(LPARAM(&first as *const _ as isize)),
    );
    // Pills drawn on WM_DRAWITEM; Enter still means OK through DM_GETDEFID.
    st.ok = mk(
        w!("BUTTON"),
        &HSTRING::from(tr("dlg.details.ok")),
        WS_TABSTOP.0 | BS_OWNERDRAW as u32,
        IDOK.0,
    );
    st.cancel = mk(
        w!("BUTTON"),
        &HSTRING::from(tr("conn.cancel")),
        WS_TABSTOP.0 | BS_OWNERDRAW as u32,
        IDCANCEL.0,
    );
}

/// The shell indices of the checked rows, in list order.
unsafe fn checked(st: &State) -> Vec<u32> {
    let count = SendMessageW(st.list, LVM_GETITEMCOUNT, None, None).0.max(0) as usize;
    (0..count)
        .filter(|&i| {
            (SendMessageW(
                st.list,
                LVM_GETITEMSTATE,
                Some(WPARAM(i)),
                Some(LPARAM(LVIS_STATEIMAGEMASK.0 as isize)),
            )
            .0 as u32
                & LVIS_STATEIMAGEMASK.0)
                >> 12
                == 2
        })
        .filter_map(|i| st.indices.get(i).copied())
        .collect()
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if msg == WM_NCCREATE {
        let cs = &*(lparam.0 as *const CREATESTRUCTW);
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, cs.lpCreateParams as isize);
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    let st = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut State;
    if st.is_null() {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    let st = &mut *st;
    match msg {
        WM_SIZE => {
            if !st.cancel.0.is_null() {
                place(hwnd, st);
            }
            LRESULT(0)
        }
        WM_GETMINMAXINFO if !st.cancel.0.is_null() => {
            // Never smaller than the buttons and a few rows need.
            let info = &mut *(lparam.0 as *mut MINMAXINFO);
            let dpi = dpi_of(hwnd);
            let mut r = RECT {
                left: 0,
                top: 0,
                right: 300 * dpi / 96,
                bottom: 260 * dpi / 96,
            };
            let _ = AdjustWindowRectExForDpi(
                &mut r,
                STYLE,
                false,
                WINDOW_EX_STYLE(0),
                GetDpiForWindow(hwnd),
            );
            info.ptMinTrackSize = windows::Win32::Foundation::POINT {
                x: r.right - r.left,
                y: r.bottom - r.top,
            };
            LRESULT(0)
        }
        WM_DPICHANGED => {
            let frame_dpi = (wparam.0 & 0xFFFF) as u32;
            let f = theme::ui_font(&st.theme, frame_dpi);
            for h in [st.hint, st.list, st.ok, st.cancel] {
                SendMessageW(h, WM_SETFONT, Some(WPARAM(f.0 as usize)), Some(LPARAM(1)));
            }
            let old = std::mem::replace(&mut st.font, f);
            let _ = DeleteObject(old.into());
            let r = &*(lparam.0 as *const RECT);
            let _ = SetWindowPos(
                hwnd,
                None,
                r.left,
                r.top,
                r.right - r.left,
                r.bottom - r.top,
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
            LRESULT(0)
        }
        WM_ERASEBKGND => {
            let dc = HDC(wparam.0 as *mut c_void);
            let mut rc = RECT::default();
            let _ = GetClientRect(hwnd, &mut rc);
            FillRect(dc, &rc, st.bg);
            LRESULT(1)
        }
        WM_CTLCOLORSTATIC => {
            let hdc = HDC(wparam.0 as *mut c_void);
            SetTextColor(hdc, COLORREF(st.theme.secondary_text));
            SetBkColor(hdc, COLORREF(st.theme.surface));
            LRESULT(st.bg.0 as isize)
        }
        WM_DRAWITEM => {
            let di = &*(lparam.0 as *const DRAWITEMSTRUCT);
            let ok = di.CtlID as i32 == IDOK.0;
            crate::connect::draw_pill(
                &st.theme,
                st.font,
                if ok {
                    tr("dlg.details.ok")
                } else {
                    tr("conn.cancel")
                },
                di,
            );
            LRESULT(1)
        }
        WM_NOTIFY => {
            let hdr = &*(lparam.0 as *const NMHDR);
            if hdr.code == LVN_ITEMCHANGING && hdr.idFrom == ID_LIST as usize {
                let nm = &*(lparam.0 as *const NMLISTVIEW);
                let shell = st.indices.get(nm.iItem.max(0) as usize).copied().unwrap_or(u32::MAX);
                return LRESULT(isize::from(blocks_uncheck(
                    shell,
                    nm.uChanged.0,
                    nm.uNewState,
                )));
            }
            LRESULT(0)
        }
        // IsDialogMessage asks this to find the Enter button; without it Enter does nothing in a plain window.
        DM_GETDEFID => LRESULT((DC_HASDEFID << 16) | IDOK.0 as isize),
        WM_COMMAND => {
            match (wparam.0 & 0xFFFF) as i32 {
                x if x == IDOK.0 => {
                    st.result = Some(checked(st));
                    st.done = true;
                }
                x if x == IDCANCEL.0 => st.done = true,
                _ => {}
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            st.done = true;
            LRESULT(0)
        }
        WM_NCDESTROY => {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0); // `run` owns and drops the State
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

/// Shows `rows` modally over `parent`: the shell indices checked on OK (Name always), None on Cancel or close.
pub(crate) fn run(parent: HWND, t: &Theme, rows: &[Row]) -> Option<Vec<u32>> {
    register();
    unsafe {
        let frame_dpi = GetDpiForWindow(parent).max(96);
        // Its own font: the main window replaces (and deletes) its font on a text size change while this is open.
        let font = theme::ui_font(t, frame_dpi);
        let font = if font.is_invalid() {
            HFONT(GetStockObject(DEFAULT_GUI_FONT).0)
        } else {
            font
        };
        let mut st = Box::new(State {
            theme: t.clone(),
            font,
            bg: CreateSolidBrush(COLORREF(t.surface)),
            hint: HWND::default(),
            list: HWND::default(),
            ok: HWND::default(),
            cancel: HWND::default(),
            indices: Vec::new(),
            result: None,
            done: false,
        });
        let dpi = theme::text_dpi(frame_dpi) as i32;
        let mut pr = RECT::default();
        if GetWindowRect(parent, &mut pr).is_err() {
            pr = RECT {
                left: 0,
                top: 0,
                right: GetSystemMetrics(SM_CXSCREEN),
                bottom: GetSystemMetrics(SM_CYSCREEN),
            };
        }
        let wr = crate::fit::window_rect(
            (CLIENT.0 * dpi / 96, CLIENT.1 * dpi / 96),
            STYLE,
            frame_dpi,
            &pr,
        );
        let hinst = GetModuleHandleW(None).map(Into::into).unwrap_or_default();
        let created = CreateWindowExW(
            crate::rtl::layout(),
            w!("RexDetails"),
            &HSTRING::from(tr("dlg.details.title")),
            STYLE,
            wr.left,
            wr.top,
            wr.right - wr.left,
            wr.bottom - wr.top,
            Some(parent),
            None,
            Some(hinst),
            Some(&mut *st as *mut State as *const c_void),
        );
        let result = match created {
            Ok(hwnd) => {
                // A contrast theme keeps the system's caption and frame.
                if t.contrast.is_none() {
                    let dark = t.dark as i32;
                    let _ = DwmSetWindowAttribute(
                        hwnd,
                        DWMWA_USE_IMMERSIVE_DARK_MODE,
                        &dark as *const i32 as *const c_void,
                        4,
                    );
                    // The title bar and frame merge into the card.
                    for attr in [DWMWA_CAPTION_COLOR, DWMWA_BORDER_COLOR] {
                        let _ = DwmSetWindowAttribute(
                            hwnd,
                            attr,
                            &t.surface as *const u32 as *const c_void,
                            4,
                        );
                    }
                }
                create_children(hwnd, &mut st, rows);
                // The WM_SIZE of creation came before the controls.
                place(hwnd, &st);
                let _ = EnableWindow(parent, false);
                let _ = ShowWindow(hwnd, SW_SHOW);
                let _ = SetFocus(Some(st.list));
                let mut msg = MSG::default();
                #[allow(clippy::while_immutable_condition)]
                // st.done is set by the window procedure during GetMessageW
                while !st.done {
                    if !GetMessageW(&mut msg, None, 0, 0).as_bool() {
                        PostQuitMessage(msg.wParam.0 as i32); // re-post WM_QUIT for the outer loop
                        break;
                    }
                    if !IsDialogMessageW(hwnd, &msg).as_bool() {
                        let _ = TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    }
                }
                let _ = EnableWindow(parent, true); // before destroy, so activation returns to the parent
                let _ = DestroyWindow(hwnd);
                st.result.take()
            }
            Err(_) => None,
        };
        let _ = DeleteObject(st.bg.into());
        if !st.font.is_invalid() {
            let _ = DeleteObject(st.font.into());
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn name_cannot_be_unchecked() {
        let unchecked = 1 << 12;
        let checked = 2 << 12;
        assert!(
            blocks_uncheck(0, LVIF_STATE.0, unchecked),
            "Name to unchecked"
        );
        assert!(!blocks_uncheck(0, LVIF_STATE.0, checked), "Name to checked");
        assert!(
            !blocks_uncheck(3, LVIF_STATE.0, unchecked),
            "another column"
        );
        assert!(
            !blocks_uncheck(0, LVIF_TEXT.0, unchecked),
            "a change that is no state's"
        );
    }

    #[test]
    fn layout_keeps_the_rows_apart_at_any_scale() {
        for dpi in [96, 144, 216] {
            let [hint, list, ok, cancel] = layout(CLIENT.0 * dpi / 96, CLIENT.1 * dpi / 96, dpi);
            assert!(list.1 >= hint.1 + hint.3, "the list is below the hint");
            assert!(
                ok.1 >= list.1 + list.3 && ok.1 == cancel.1,
                "the buttons are below the list"
            );
            assert!(ok.0 + ok.2 <= cancel.0, "OK left of Cancel");
        }
        // A short window: the list keeps a few rows, the window scrolls nothing (the buttons may overlap it then).
        let [_, list, ..] = layout(420, 100, 96);
        assert!(list.3 >= 48);
    }
}

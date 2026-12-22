//! The setup window (`--setup`, or the exe under its release name `rexplorer-setup-*.exe` started without arguments):
//! a check box per install option, then Install runs the same flows as `--install`, `--import-explorer` and
//! `--register` / `--unregister`. Over an installed copy the boxes show what is set now, so it also changes the options.
//! Nothing is written before Install. Made like sync_dialog.rs, but a window of its own, with no main window behind it.

use std::ffi::c_void;

use rexplorer_core::i18n::{tr, trf};
use rexplorer_core::settings::{self, Settings, Theme};
use rexplorer_core::{install, register};
use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DWMWA_BORDER_COLOR,
    DWMWA_CAPTION_COLOR,
    DWMWA_USE_IMMERSIVE_DARK_MODE,
    DwmSetWindowAttribute,
};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::*;
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
    GetDpiForSystem,
    GetDpiForWindow,
    SetProcessDpiAwarenessContext,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetFocus, SetFocus};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{HSTRING, PCWSTR, w};

use crate::folder_options::{Fonts, Kind, draw_option};
use crate::theme;
use crate::ui::{self, InstallOutcome};

/// The check boxes, top to bottom; their control ids are `ID_OPTION` + the position (smoke.ps1 uses them).
const OPTIONS: [&str; 4] = [
    "dlg.setup.default",
    "dlg.setup.import",
    "dlg.install.check_updates",
    "dlg.setup.launch",
];
const DEFAULT: usize = 0;
const IMPORT: usize = 1;
const UPDATES: usize = 2;
const LAUNCH: usize = 3;
const ID_OPTION: i32 = 600;
const DM_GETDEFID: u32 = 0x0400; // WM_USER
const DC_HASDEFID: isize = 0x534B;
const STYLE: WINDOW_STYLE =
    WINDOW_STYLE(WS_OVERLAPPED.0 | WS_CAPTION.0 | WS_SYSMENU.0 | WS_MINIMIZEBOX.0);
/// Client size in 96-DPI pixels.
const CLIENT: (i32, i32) = (500, 392);

type Rc4 = (i32, i32, i32, i32); // x, y, w, h

struct Layout {
    title: Rc4,
    about: Rc4,
    options: [Rc4; 4],
    ok: Rc4,
    cancel: Rc4,
}

/// Each option has room for two lines of text.
fn layout(dpi: i32) -> Layout {
    let s = |v: i32| v * dpi / 96;
    let (pad, wide, btn_w, btn_h) = (s(24), s(CLIENT.0 - 48), s(112), s(32));
    let by = s(CLIENT.1) - pad - btn_h;
    let right = pad + wide;
    Layout {
        title: (pad, s(20), wide, s(32)),
        about: (pad, s(56), wide, s(80)),
        options: std::array::from_fn(|i| (pad, s(144 + 44 * i as i32), wide, s(40))),
        ok: (right - 2 * btn_w - s(8), by, btn_w, btn_h),
        cancel: (right - btn_w, by, btn_w, btn_h),
    }
}

struct State {
    theme: Theme,
    fonts: Fonts,
    title_font: HFONT,
    bg: HBRUSH,
    title: HWND,
    about: HWND,
    options: Vec<HWND>,
    ok: HWND,
    cancel: HWND,
    scroll: crate::fit::Scroll,
    /// The control that had the keyboard when the window was left.
    focus: HWND,
    /// What closing the window reports: Cancelled until something was tried.
    outcome: InstallOutcome,
    done: bool,
}

fn dpi_of(h: HWND) -> i32 {
    theme::text_dpi(unsafe { GetDpiForWindow(h) }) as i32
}

fn fonts(t: &Theme, frame_dpi: u32) -> (Fonts, HFONT) {
    let fonts = Fonts {
        ui: theme::ui_font(t, frame_dpi),
        glyphs: theme::icon_font(theme::text_dpi(frame_dpi), 16),
    };
    (fonts, theme::header_font(t, frame_dpi, 16))
}

unsafe fn checked(h: HWND) -> bool {
    SendMessageW(h, BM_GETCHECK, None, None).0 == 1
}

/// Whether the installed copy opens folders now, for the first box.
fn is_default() -> bool {
    install::registered_exe(&install::default_dir())
        .is_ok_and(|exe| register::is_registered(&install::classes(&install::reg_base()), &exe))
}

fn error_box(owner: HWND, text: &str) {
    let t = HSTRING::from(text);
    unsafe {
        MessageBoxW(
            Some(owner),
            PCWSTR(t.as_ptr()),
            w!("rexplorer"),
            crate::rtl::message_box() | MB_OK | MB_ICONERROR,
        )
    };
}

/// Install: each chosen step in order, stopping at the first that fails (it has said why). Every step runs again on
/// another try, whatever an earlier one left half done: `is_default` reads one key of several, so it decides nothing.
unsafe fn apply(hwnd: HWND, on: [bool; 4]) -> bool {
    // Before the install, which starts a running desktop helper again: one just started could not be stopped yet.
    if !on[DEFAULT]
        && !matches!(
            ui::register_flow(Some(hwnd), true, false, false),
            InstallOutcome::Done
        )
    {
        return false;
    }
    if !matches!(
        ui::install_flow(Some(hwnd), false, false, false, Some(on[UPDATES])),
        InstallOutcome::Done
    ) {
        return false;
    }
    if on[IMPORT] && !ui::import_explorer_flow(None, false, true) {
        error_box(
            hwnd,
            &trf(
                "dlg.import.failed",
                &[("path", &settings::dir().join("settings.ini").display())],
            ),
        );
        return false;
    }
    if on[DEFAULT]
        && !matches!(
            ui::register_flow(Some(hwnd), false, false, false),
            InstallOutcome::Done
        )
    {
        return false;
    }
    let dir = install::default_dir();
    if !on[LAUNCH]
        || std::process::Command::new(dir.join("rexplorer.exe"))
            .current_dir(&dir)
            .spawn()
            .is_err()
    {
        let t = HSTRING::from(trf(
            "dlg.setup.done",
            &[("version", &env!("CARGO_PKG_VERSION"))],
        ));
        MessageBoxW(
            Some(hwnd),
            PCWSTR(t.as_ptr()),
            w!("rexplorer"),
            crate::rtl::message_box() | MB_OK | MB_ICONINFORMATION,
        );
    }
    true
}

unsafe fn create_children(hwnd: HWND, st: &mut State, on: [bool; 4], installed: bool) {
    let hinst = GetModuleHandleW(None).map(Into::into).unwrap_or_default();
    let mk = |class: PCWSTR, text: &str, style: u32, id: i32, font: HFONT| {
        let h = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            class,
            &HSTRING::from(text),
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
            Some(WPARAM(font.0 as usize)),
            Some(LPARAM(1)),
        );
        h
    };
    const SS_NOPREFIX: u32 = 0x80;
    st.title = mk(
        w!("STATIC"),
        &trf(
            "dlg.setup.title",
            &[("version", &env!("CARGO_PKG_VERSION"))],
        ),
        SS_NOPREFIX,
        -1,
        st.title_font,
    );
    let about = if installed {
        "dlg.setup.about_update"
    } else {
        "dlg.setup.about"
    };
    st.about = mk(
        w!("STATIC"),
        &trf(about, &[("dir", &install::default_dir().display())]),
        SS_NOPREFIX,
        -1,
        st.fonts.ui,
    );
    for (i, key) in OPTIONS.into_iter().enumerate() {
        let h = mk(
            w!("BUTTON"),
            tr(key),
            WS_TABSTOP.0 | BS_AUTOCHECKBOX as u32,
            ID_OPTION + i as i32,
            st.fonts.ui,
        );
        SendMessageW(h, BM_SETCHECK, Some(WPARAM(on[i] as usize)), None);
        st.options.push(h);
    }
    // Pills drawn on WM_DRAWITEM; Enter still means Install through DM_GETDEFID.
    st.ok = mk(
        w!("BUTTON"),
        tr("dlg.setup.install"),
        WS_TABSTOP.0 | BS_OWNERDRAW as u32,
        IDOK.0,
        st.fonts.ui,
    );
    st.cancel = mk(
        w!("BUTTON"),
        tr("conn.cancel"),
        WS_TABSTOP.0 | BS_OWNERDRAW as u32,
        IDCANCEL.0,
        st.fonts.ui,
    );
}

fn content(hwnd: HWND) -> (i32, i32) {
    let dpi = dpi_of(hwnd);
    (CLIENT.0 * dpi / 96, CLIENT.1 * dpi / 96)
}

unsafe fn place(hwnd: HWND, st: &State) {
    let l = layout(dpi_of(hwnd));
    let fixed = [(st.title, l.title), (st.about, l.about), (st.ok, l.ok), (st.cancel, l.cancel)];
    for (h, r) in fixed.into_iter().chain(st.options.iter().copied().zip(l.options)) {
        let _ = MoveWindow(h, r.0 - st.scroll.x, r.1 - st.scroll.y, r.2, r.3, true);
    }
}

/// The boxes are real check boxes, so a screen reader hears them; they are painted as Folder options paints its own.
unsafe fn paint_option(st: &State, lparam: LPARAM) -> Option<LRESULT> {
    let hdr = &*(lparam.0 as *const NMHDR);
    let i = st.options.iter().position(|h| *h == hdr.hwndFrom)?;
    if hdr.code != NM_CUSTOMDRAW {
        return None;
    }
    let cd = &*(lparam.0 as *const NMCUSTOMDRAW);
    if cd.dwDrawStage != CDDS_PREPAINT {
        return Some(LRESULT(CDRF_DODEFAULT as isize));
    }
    FillRect(cd.hdc, &cd.rc, st.bg);
    let focus = cd.uItemState.0 & CDIS_FOCUS.0 != 0;
    draw_option(
        cd.hdc,
        &cd.rc,
        Kind::Check,
        checked(hdr.hwndFrom),
        true,
        focus,
        tr(OPTIONS[i]),
        &st.theme,
        &st.fonts,
        dpi_of(hdr.hwndFrom),
        st.theme.surface,
    );
    Some(LRESULT(CDRF_SKIPDEFAULT as isize))
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if msg == WM_NCCREATE {
        let cs = &*(lparam.0 as *const CREATESTRUCTW);
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, cs.lpCreateParams as isize);
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    let p = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut State;
    if p.is_null() {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    // Before the reference below: the message boxes of `apply` pump messages back into this procedure.
    if msg == WM_COMMAND && (wparam.0 & 0xFFFF) as i32 == IDOK.0 {
        let boxes = { &*p }.options.clone();
        let on: [bool; 4] = std::array::from_fn(|i| boxes.get(i).is_some_and(|h| checked(*h)));
        let old = SetCursor(LoadCursorW(None, IDC_WAIT).ok());
        let ok = apply(hwnd, on);
        SetCursor(Some(old));
        (*p).outcome = if ok {
            InstallOutcome::Done
        } else {
            InstallOutcome::Failed
        };
        (*p).done = ok;
        return LRESULT(0);
    }
    let st = &mut *p;
    match msg {
        WM_SIZE => {
            if !st.cancel.0.is_null() {
                st.scroll.fit(hwnd, content(hwnd));
                place(hwnd, st);
            }
            LRESULT(0)
        }
        WM_VSCROLL | WM_HSCROLL | WM_MOUSEWHEEL => {
            if st.scroll.on_message(hwnd, msg, wparam, 32 * dpi_of(hwnd) / 96) {
                place(hwnd, st);
                let _ = InvalidateRect(Some(hwnd), None, true);
            }
            LRESULT(0)
        }
        WM_DPICHANGED => {
            let frame_dpi = (wparam.0 & 0xFFFF) as u32;
            let (new, title) = fonts(&st.theme, frame_dpi);
            SendMessageW(
                st.title,
                WM_SETFONT,
                Some(WPARAM(title.0 as usize)),
                Some(LPARAM(1)),
            );
            for h in st.options.iter().copied().chain([st.about, st.ok, st.cancel]) {
                SendMessageW(
                    h,
                    WM_SETFONT,
                    Some(WPARAM(new.ui.0 as usize)),
                    Some(LPARAM(1)),
                );
            }
            let old = std::mem::replace(&mut st.fonts, new);
            for f in [old.ui, old.glyphs, std::mem::replace(&mut st.title_font, title)] {
                let _ = DeleteObject(f.into());
            }
            let r = crate::fit::window_rect(
                content(hwnd),
                STYLE,
                frame_dpi,
                &*(lparam.0 as *const RECT),
            );
            let _ = SetWindowPos(
                hwnd,
                None,
                r.left,
                r.top,
                r.right - r.left,
                r.bottom - r.top,
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
            let _ = InvalidateRect(Some(hwnd), None, true);
            LRESULT(0)
        }
        WM_ERASEBKGND => {
            let mut rc = RECT::default();
            let _ = GetClientRect(hwnd, &mut rc);
            FillRect(HDC(wparam.0 as *mut c_void), &rc, st.bg);
            LRESULT(1)
        }
        WM_CTLCOLORSTATIC => {
            let hdc = HDC(wparam.0 as *mut c_void);
            let title = lparam.0 == st.title.0 as isize;
            SetTextColor(
                hdc,
                COLORREF(if title {
                    st.theme.text
                } else {
                    st.theme.secondary_text
                }),
            );
            SetBkColor(hdc, COLORREF(st.theme.surface));
            LRESULT(st.bg.0 as isize)
        }
        WM_DRAWITEM => {
            let di = &*(lparam.0 as *const DRAWITEMSTRUCT);
            crate::connect::draw_pill(
                &st.theme,
                st.fonts.ui,
                if di.CtlID as i32 == IDOK.0 {
                    tr("dlg.setup.install")
                } else {
                    tr("conn.cancel")
                },
                di,
            );
            LRESULT(1)
        }
        WM_NOTIFY => {
            paint_option(st, lparam).unwrap_or_else(|| DefWindowProcW(hwnd, msg, wparam, lparam))
        }
        // IsDialogMessage asks this which button Enter presses: an owner-drawn one does not say so itself.
        DM_GETDEFID => LRESULT(
            (DC_HASDEFID << 16)
                | if GetFocus() == st.cancel {
                    IDCANCEL.0
                } else {
                    IDOK.0
                } as isize,
        ),
        // Back from a message box or another window, the keyboard returns to the control it left.
        WM_ACTIVATE if wparam.0 & 0xFFFF == 0 => {
            st.focus = GetFocus();
            LRESULT(0)
        }
        WM_SETFOCUS => {
            let _ = SetFocus(Some(st.focus));
            LRESULT(0)
        }
        WM_COMMAND if (wparam.0 & 0xFFFF) as i32 == IDCANCEL.0 => {
            st.done = true;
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

/// Shows the window until Install worked or it is closed. The process exits right after, so nothing is freed here.
pub(crate) unsafe fn run() -> InstallOutcome {
    let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    let _com = rexplorer_core::com::ComInit::ole();
    let saved = Settings::load();
    let profile = saved.active_profile();
    let base = saved.theme(settings::resolve_theme_name(
        &profile.theme,
        rexplorer_core::import_explorer::apps_use_dark(),
    ));
    let t = theme::effective_theme(base, theme::high_contrast_on(), theme::sys_color);
    let installed = install::is_installed(&install::default_dir());
    let on = [is_default(), !installed, profile.check_updates, true];

    let hinst: HINSTANCE = GetModuleHandleW(None).map(Into::into).unwrap_or_default();
    let wc = WNDCLASSW {
        hInstance: hinst,
        hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
        hIcon: LoadIconW(Some(hinst), PCWSTR(std::ptr::without_provenance(1))).unwrap_or_default(),
        lpfnWndProc: Some(wndproc),
        lpszClassName: w!("RexSetup"),
        ..Default::default()
    };
    RegisterClassW(&wc);
    let (ui, title_font) = fonts(&t, GetDpiForSystem());
    let mut st = Box::new(State {
        theme: t.clone(),
        fonts: ui,
        title_font,
        bg: CreateSolidBrush(COLORREF(t.surface)),
        title: HWND::default(),
        about: HWND::default(),
        options: Vec::new(),
        ok: HWND::default(),
        cancel: HWND::default(),
        scroll: Default::default(),
        focus: HWND::default(),
        outcome: InstallOutcome::Cancelled,
        done: false,
    });
    let p: *mut State = &mut *st;
    let frame_dpi = GetDpiForSystem();
    let dpi = theme::text_dpi(frame_dpi) as i32;
    let screen = RECT {
        left: 0,
        top: 0,
        right: GetSystemMetrics(SM_CXSCREEN),
        bottom: GetSystemMetrics(SM_CYSCREEN),
    };
    let wr = crate::fit::window_rect(
        (CLIENT.0 * dpi / 96, CLIENT.1 * dpi / 96),
        STYLE,
        frame_dpi,
        &screen,
    );
    let created = CreateWindowExW(
        crate::rtl::layout(),
        w!("RexSetup"),
        &HSTRING::from(tr("dlg.setup.caption")),
        STYLE,
        wr.left,
        wr.top,
        wr.right - wr.left,
        wr.bottom - wr.top,
        None,
        None,
        Some(hinst),
        Some(p as *const c_void),
    );
    let Ok(hwnd) = created else {
        return InstallOutcome::Failed;
    };
    // A contrast theme keeps the system's caption and frame.
    if t.contrast.is_none() {
        theme::apply_control(hwnd, &t); // its scroll bars, when it has them
        let dark = t.dark as i32;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            &dark as *const i32 as *const c_void,
            4,
        );
        for attr in [DWMWA_CAPTION_COLOR, DWMWA_BORDER_COLOR] {
            let _ = DwmSetWindowAttribute(hwnd, attr, &t.surface as *const u32 as *const c_void, 4);
        }
    }
    create_children(hwnd, &mut *p, on, installed);
    (*p).scroll.fit(hwnd, content(hwnd));
    place(hwnd, &*p);
    let _ = ShowWindow(hwnd, SW_SHOW);
    let _ = SetForegroundWindow(hwnd);
    let first = { &*p }.options.first().copied().unwrap_or_default();
    (*p).focus = first;
    let _ = SetFocus(Some(first));
    let mut msg = MSG::default();
    while !(*p).done && GetMessageW(&mut msg, None, 0, 0).as_bool() {
        if !IsDialogMessageW(hwnd, &msg).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        if msg.message == WM_KEYDOWN && (*p).scroll.reveal(hwnd, GetFocus()) {
            place(hwnd, &*p);
            let _ = InvalidateRect(Some(hwnd), None, true);
        }
    }
    let _ = DestroyWindow(hwnd);
    st.outcome
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layout_keeps_the_rows_apart_at_any_scale() {
        for dpi in [96, 144, 216, 432] {
            let l = layout(dpi);
            let bottom = |r: Rc4| r.1 + r.3;
            assert!(
                l.about.1 >= bottom(l.title) && l.options[0].1 >= bottom(l.about),
                "{dpi}"
            );
            assert!(
                l.options.windows(2).all(|w| w[1].1 >= bottom(w[0])),
                "{dpi}"
            );
            assert!(
                l.ok.1 >= bottom(l.options[3]) && l.ok.0 + l.ok.2 <= l.cancel.0,
                "{dpi}"
            );
            assert!(
                bottom(l.ok) <= CLIENT.1 * dpi / 96
                    && l.cancel.0 + l.cancel.2 <= CLIENT.0 * dpi / 96,
                "{dpi}"
            );
        }
    }
}

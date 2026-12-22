//! "Connect to server": an FTP or SFTP URL builder + modal dialog, and discovery of cloud-sync roots.
#![allow(dead_code)] // wired into main.rs by a later integration step

use std::ffi::c_void;
use std::path::Path;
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
use windows::Win32::Storage::FileSystem::{GetLogicalDrives, GetVolumeInformationW};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::{
    DRAWITEMSTRUCT,
    ODS_DISABLED,
    ODS_FOCUS,
    ODS_SELECTED,
    SetWindowTheme,
};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{EnableWindow, GetFocus, SetFocus};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{HSTRING, PCWSTR, w};

use crate::theme;

/// Everything outside [A-Za-z0-9-._~] becomes %XX (UTF-8 bytes).
fn percent_encode(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

pub fn ftp_url(host: &str, port: Option<u16>, user: &str, password: &str, path: &str) -> String {
    let mut url = String::from("ftp://");
    if !user.is_empty() {
        url.push_str(&percent_encode(user));
        if !password.is_empty() {
            url.push(':');
            url.push_str(&percent_encode(password));
        }
        url.push('@');
    }
    url.push_str(host);
    if let Some(p) = port {
        url.push_str(&format!(":{p}"));
    }
    url.push('/');
    let path = path.replace('\\', "/");
    url.push_str(
        &path
            .trim_start_matches('/')
            .split('/')
            .map(percent_encode)
            .collect::<Vec<_>>()
            .join("/"),
    );
    url
}

/// The host goes into the URL raw, so it must not be able to end the authority or smuggle in a userinfo/port.
fn valid_host(h: &str) -> bool {
    !h.is_empty()
        && !h.chars().any(|c| {
            matches!(c, '@' | '/' | '\\' | '?' | '#' | ':') || c.is_whitespace() || c.is_control()
        })
}

/// An `ftp://` address, in any case.
pub fn is_ftp(name: &str) -> bool {
    name.get(..6).is_some_and(|p| p.eq_ignore_ascii_case("ftp://"))
}

/// `name` without the password of every `scheme://user:password@host/..` in it, for titles, the address box, the
/// recent list, the session file, new-window arguments and messages; other names unchanged.
/// A scheme is two or more scheme characters (one is a drive letter) wherever it starts, so blanks, quotes or
/// invisible characters before it and a sentence around it (an error text) do not hide it, followed by any run of
/// slashes of either kind (`ftp:/`, `ftp:\\`, `ftp:///`).
/// The user info ends at the last `@` of the authority (the text up to the next `/`, `?` or `#`, where the shell
/// ends it too; a `\` is a password character to the shell), so an `@` in the path never moves the host: a folder a
/// server names `x@other.example` cannot turn a saved address into one for `other.example`.
/// An address is read once, up to the next blank or quote after its host (a text can hold several addresses), so a
/// folder named like a scheme (`ab:/x:y@z`) is left as it is.
/// `ftp_url` percent-encodes `/`, `@`, `:`, `%`, `?`, `#` and blanks, but a password typed raw into the address box
/// may hold a `/`, which ends the authority early. Then what is left of the host is `name:text` with text that is no
/// port number, and the password runs to the last `@` of the whole text: too much hidden rather than too little (in
/// an error text that can take the error code with it).
/// shortcut: a raw password that is all digits up to its first `/` reads as a port and is shown, and so is the
/// password of `ftp:user:password@host` (no slash; the shell refuses that address); encode the `/`, type the `//`.
/// A folder named like a scheme with a password, after a blank in the path (`/my dir/ab:/x:y@z/`), loses its `:y`
/// in the name shown and saved: the same host, another folder name. Addresses joined with no blank or quote
/// between them (`http://a/x;ftp://u:pw@h/`) are one address, to the shell too, and the later password is shown.
pub fn redact(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    let mut rest = name;
    while let Some((cut, end)) = password(rest) {
        out.push_str(&rest[..cut.start]);
        out.push_str(&rest[cut.end..end]);
        rest = &rest[end..];
    }
    out.push_str(rest);
    out
}

/// The first password in `s`: the bytes from the `:` before it up to the `@` after it, and where its address ends.
fn password(s: &str) -> Option<(std::ops::Range<usize>, usize)> {
    let b = s.as_bytes();
    let scheme_char = |c: u8| c.is_ascii_alphanumeric() || matches!(c, b'+' | b'-' | b'.');
    let slash = |c: u8| matches!(c, b'/' | b'\\');
    let mut colon = 2;
    while colon + 1 < b.len() {
        if b[colon] != b':'
            || !slash(b[colon + 1])
            || !scheme_char(b[colon - 1])
            || !scheme_char(b[colon - 2])
        {
            colon += 1;
            continue;
        }
        let start = colon + 1 + b[colon + 1..].iter().take_while(|&&c| slash(c)).count();
        let rest = &s[start..];
        let ends_at = |from: usize| {
            start
                + from
                + rest[from..]
                    .find(|c: char| c.is_whitespace() || matches!(c, '"' | '\''))
                    .unwrap_or(rest.len() - from)
        };
        let auth = &rest[..rest.find(['/', '?', '#']).unwrap_or(rest.len())];
        let host_at = auth.rfind('@').map_or(0, |at| at + 1);
        if let Some(c) = auth[..host_at].find(':') {
            return Some((start + c..start + host_at - 1, ends_at(host_at)));
        }
        // No password in the user info. A host that is `name:text`, text being no port, is the start of a raw
        // password cut short by its `/` (`[` starts an IPv6 host, whose colons are its own).
        let host = &auth[host_at..];
        let c = host.find(':').filter(|&c| {
            !host.starts_with('[') && !host[c + 1..].bytes().all(|d| d.is_ascii_digit())
        });
        if let Some((c, at)) = c.and_then(|c| {
            rest.rfind('@').filter(|&at| at > host_at + c).map(|at| (host_at + c, at))
        }) {
            return Some((start + c..start + at, ends_at(at)));
        }
        // The shell ignores what follows a `?` or `#`. With an `@` after it, that is the rest of a raw password whose
        // start read as a port (`ftp://bob:2024#Summer@host/` opens `ftp://bob:2024/`): the name ends where the
        // shell's does.
        if rest[auth.len()..].starts_with(['?', '#'])
            && let Some(at) = rest.rfind('@').filter(|&at| at > auth.len())
        {
            let end = ends_at(at);
            return Some((start + auth.len()..end, end));
        }
        // No password here: the next address starts after this one, not inside its path.
        colon = ends_at(0).max(colon + 1);
    }
    None
}

/// The JSON string after the first `"path":`; shortcut: any `\x` escape yields `x` (no \uXXXX), enough for paths.
fn dropbox_path(json: &str) -> Option<String> {
    let rest = json[json.find("\"path\":")? + 7..].trim_start().strip_prefix('"')?;
    let mut out = String::new();
    let mut chars = rest.chars();
    loop {
        match chars.next()? {
            '"' => return Some(out),
            '\\' => out.push(chars.next()?),
            c => out.push(c),
        }
    }
}

pub fn cloud_roots() -> Vec<(String, String)> {
    let mut roots = Vec::new();
    let env = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty());
    if let Some(p) = env("OneDrive").filter(|p| Path::new(p).is_dir()) {
        roots.push(("OneDrive".to_string(), p));
    }
    unsafe {
        let mask = GetLogicalDrives();
        for i in 0..26u32 {
            if mask & (1 << i) == 0 {
                continue;
            }
            let root = format!("{}:\\", (b'A' + i as u8) as char);
            let mut label = [0u16; 261];
            let ok = GetVolumeInformationW(
                &HSTRING::from(root.as_str()),
                Some(&mut label),
                None,
                None,
                None,
                None,
            );
            let len = label.iter().position(|&c| c == 0).unwrap_or(label.len());
            if ok.is_ok() && String::from_utf16_lossy(&label[..len]).contains("Google Drive") {
                roots.push(("Google Drive".to_string(), root));
            }
        }
    }
    let dropbox = ["APPDATA", "LOCALAPPDATA"]
        .iter()
        .filter_map(|k| env(k))
        .filter_map(|d| {
            std::fs::read_to_string(Path::new(&d).join("Dropbox").join("info.json")).ok()
        })
        .find_map(|j| dropbox_path(&j));
    if let Some(p) = dropbox {
        roots.push(("Dropbox".to_string(), p));
    }
    if let Some(p) = env("USERPROFILE")
        .map(|u| Path::new(&u).join("iCloudDrive"))
        .filter(|p| p.is_dir())
    {
        roots.push(("iCloud Drive".to_string(), p.to_string_lossy().into_owned()));
    }
    roots
}

// ---- dialog ----

const ID_HOST: i32 = 101; // edits are ID_HOST.. in label order
const ID_CHOICE: i32 = 100;
const LABELS: [&str; 5] = ["conn.host", "conn.port", "conn.user", "conn.password", "conn.path"];
const PROTOCOLS: [&str; 2] = ["FTP", "SFTP"];
const CBN_SELCHANGE: u32 = 1;
const DM_GETDEFID: u32 = 0x0400; // WM_USER
const DC_HASDEFID: isize = 0x534B;
const STYLE: WINDOW_STYLE = WINDOW_STYLE(WS_POPUP.0 | WS_CAPTION.0 | WS_SYSMENU.0);

/// A small themed form: a title, an optional line of text above the fields, labeled one-line fields (`masked`
/// shows dots) and OK / Cancel. The Connect dialog and the archive password prompt.
pub struct Form<'a> {
    pub title: String,
    pub note: Option<String>,
    /// i18n keys.
    pub labels: &'a [&'static str],
    pub masked: Option<usize>,
    pub ok: String,
}

/// A drop-down list above a form's fields: its label's i18n key, its items, and what a new pick does to the fields.
pub struct Choice<'a> {
    pub label: &'static str,
    pub items: &'a [&'a str],
    pub changed: unsafe fn(usize, &[HWND]),
}

struct State {
    theme: Theme,
    font: HFONT,
    /// The dialog's own font (the same as `font`), deleted when it closes or a DPI change replaces it.
    own: HFONT,
    /// The dialog is one surface card; fields are outlined on it.
    bg: HBRUSH,
    note: HWND,
    /// The drop-down list, if the form has one: the first row; `labels` then starts with its label.
    choice: HWND,
    changed: Option<unsafe fn(usize, &[HWND])>,
    labels: Vec<HWND>,
    metrics: Metrics,
    edits: Vec<HWND>,
    ok: HWND,
    cancel: HWND,
    ok_text: String,
    masked: Option<usize>,
    /// Each field's text as typed, on OK.
    result: Option<Vec<Vec<u16>>>,
    done: bool,
    /// Where the content is scrolled to: a work area smaller than the dialog shows part of it.
    scroll: crate::fit::Scroll,
}

type Rc4 = (i32, i32, i32, i32); // x, y, w, h

#[derive(Debug)]
struct Layout {
    note: Rc4,
    labels: Vec<Rc4>,
    edits: Vec<Rc4>,
    connect: Rc4,
    cancel: Rc4,
}

/// Client size, in 96-DPI pixels, for `rows` fields (a note takes a row): 440 x 280 for Connect's five.
#[derive(Clone, Copy)]
struct Metrics {
    dpi: i32,
    label: i32,
    row: i32,
    button: i32,
    field: i32,
}

impl Metrics {
    unsafe fn measure(
        dpi: u32,
        font: HFONT,
        labels: impl Iterator<Item = &'static str>,
        ok: &str,
    ) -> Self {
        let d = |v: i32| v * dpi as i32 / 96;
        let dc = CreateCompatibleDC(None);
        let old = SelectObject(dc, font.into());
        let width = |text: &str| {
            let mut size = windows::Win32::Foundation::SIZE::default();
            let _ = GetTextExtentPoint32W(dc, &text.encode_utf16().collect::<Vec<_>>(), &mut size);
            size.cx
        };
        let label = d(112).max(labels.map(|key| width(tr(key))).max().unwrap_or(0) + d(12));
        let button = d(96).max(width(ok).max(width(tr("conn.cancel"))) + d(24));
        let field = d(240).max(12 * width("0"));
        SelectObject(dc, old);
        let _ = DeleteDC(dc);
        Self {
            dpi: dpi as i32,
            label,
            button,
            field,
            row: theme::band(32, 10, dpi),
        }
    }

    fn client(self, rows: i32) -> (i32, i32) {
        let d = |v: i32| v * self.dpi / 96;
        (
            d(440).max(d(32) + self.label + self.field).max(d(40) + 2 * self.button),
            d(48) + rows * (self.row + d(8)) + self.row,
        )
    }
}

/// The DPI the dialog is laid out at: the window's, grown by the Windows text size (every control holds text).
fn dpi_of(h: HWND) -> i32 {
    theme::text_dpi(unsafe { GetDpiForWindow(h) }) as i32
}

/// Edit rects are the rounded fields; the Edit itself sits inset in its field. The note, if any, is the first row.
fn layout(cw: i32, ch: i32, metrics: Metrics, fields: usize, note: bool) -> Layout {
    let dpi = metrics.dpi;
    let s = |v: i32| v * dpi / 96;
    let (pad, label_w, row_h, gap, btn_w, btn_h) = (
        s(16),
        metrics.label,
        metrics.row,
        s(8),
        metrics.button,
        metrics.row,
    );
    let first = i32::from(note);
    let mut l = Layout {
        note: (pad, pad, cw - 2 * pad, row_h),
        labels: Vec::new(),
        edits: Vec::new(),
        connect: (0, 0, 0, 0),
        cancel: (0, 0, 0, 0),
    };
    for i in 0..fields as i32 {
        let y = pad + (first + i) * (row_h + gap);
        l.labels.push((pad, y, label_w, row_h));
        l.edits.push((pad + label_w, y, cw - 2 * pad - label_w, row_h));
    }
    let by = ch - pad - btn_h;
    l.cancel = (cw - pad - btn_w, by, btn_w, btn_h);
    l.connect = (cw - pad - 2 * btn_w - gap, by, btn_w, btn_h);
    l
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
            lpszClassName: w!("RexConnect"),
            ..Default::default()
        };
        RegisterClassW(&wc); // ERROR_CLASS_ALREADY_EXISTS is harmless
    });
}

/// The Edit's text without its terminator.
unsafe fn wide_text(h: HWND) -> Vec<u16> {
    let mut buf = vec![0u16; GetWindowTextLengthW(h) as usize + 1];
    let n = GetWindowTextW(h, &mut buf) as usize;
    buf.truncate(n);
    buf
}

/// Connect's protocol and fields as its URL; None for a host, user or path that cannot go into one.
fn collect(t: &[Vec<u16>]) -> Option<String> {
    let t: Vec<String> = t.iter().map(|w| String::from_utf16_lossy(w)).collect();
    let host = t[1].trim();
    // An unparsable port is treated as absent; the scheme's own is left out of the address.
    let port = t[2].trim().parse().ok();
    if t[0] == PROTOCOLS[1] {
        // No password: ssh asks for it in the masked prompt when it needs one.
        return sftp_url(host, port, t[3].trim(), t[5].trim());
    }
    valid_host(host).then(|| {
        ftp_url(
            host,
            port.filter(|&p| p != 21),
            t[3].trim(),
            &t[4],
            t[5].trim(),
        )
    })
}

/// `sftp://user@host:port/path` (port 22 left out), checked as an address typed in would be.
pub fn sftp_url(host: &str, port: Option<u16>, user: &str, path: &str) -> Option<String> {
    use rexplorer_core::sftp::Address;
    let host = host.strip_prefix('[').and_then(|h| h.strip_suffix(']')).unwrap_or(host);
    let a = Address {
        user: user.to_string(),
        host: host.to_string(),
        port: port.unwrap_or(22),
        path: None,
    };
    let path = path.replace('\\', "/");
    let a = if path.is_empty() {
        a
    } else {
        a.at(&format!("/{path}"))
    };
    // Read back whole: a host such as `a/b` or `a:1` would come back as another address.
    Address::parse(&a.to_url()).ok().filter(|b| *b == a).map(|a| a.to_url())
}

/// FTP or SFTP picked: the port follows unless one of the user's own is typed, and SFTP has no password field.
unsafe fn protocol_changed(i: usize, edits: &[HWND]) {
    let sftp = i == 1;
    let (port, password) = (edits[1], edits[3]);
    if matches!(
        String::from_utf16_lossy(&wide_text(port)).trim(),
        "" | "21" | "22"
    ) {
        let _ = SetWindowTextW(port, if sftp { w!("22") } else { w!("21") });
    }
    if sftp {
        let _ = SetWindowTextW(password, w!(""));
    }
    let _ = EnableWindow(password, !sftp);
}

unsafe fn create_children(hwnd: HWND, st: &mut State, form: &Form, choice: Option<&Choice>) {
    let hinst = GetModuleHandleW(None).map(Into::into).unwrap_or_default();
    let mk = |class: PCWSTR, text: PCWSTR, style: u32, ex: WINDOW_EX_STYLE, id: i32| {
        let h = CreateWindowExW(
            ex,
            class,
            text,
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
    if let Some(note) = &form.note {
        let text = HSTRING::from(note.as_str());
        // SS_CENTERIMAGE | SS_ENDELLIPSIS: one line, cut with "..." when the archive name is long.
        st.note = mk(
            w!("STATIC"),
            PCWSTR(text.as_ptr()),
            0x200 | 0x4000,
            WINDOW_EX_STYLE(0),
            -1,
        );
    }
    if let Some(c) = choice {
        let label = HSTRING::from(tr(c.label));
        st.labels.push(mk(
            w!("STATIC"),
            PCWSTR(label.as_ptr()),
            0x200, /* SS_CENTERIMAGE */
            WINDOW_EX_STYLE(0),
            -1,
        ));
        let style = WS_TABSTOP.0 | WS_VSCROLL.0 | CBS_DROPDOWNLIST as u32;
        st.choice = mk(
            w!("COMBOBOX"),
            PCWSTR::null(),
            style,
            WINDOW_EX_STYLE(0),
            ID_CHOICE,
        );
        for item in c.items {
            SendMessageW(
                st.choice,
                CB_ADDSTRING,
                None,
                Some(LPARAM(HSTRING::from(*item).as_ptr() as isize)),
            );
        }
        SendMessageW(st.choice, CB_SETCURSEL, Some(WPARAM(0)), None);
        if st.theme.dark && st.theme.contrast.is_none() {
            let _ = SetWindowTheme(st.choice, w!("DarkMode_CFD"), w!("Combobox"));
        }
        let _ = rexplorer_core::access::set_name(st.choice, tr(c.label));
        st.changed = Some(c.changed);
    }
    for (i, key) in form.labels.iter().enumerate() {
        let label = HSTRING::from(tr(key));
        st.labels.push(mk(
            w!("STATIC"),
            PCWSTR(label.as_ptr()),
            0x200, /* SS_CENTERIMAGE */
            WINDOW_EX_STYLE(0),
            -1,
        ));
        let pw = if form.masked == Some(i) {
            ES_PASSWORD as u32
        } else {
            0
        };
        let style = WS_TABSTOP.0 | ES_AUTOHSCROLL as u32 | pw;
        let edit = mk(
            w!("EDIT"),
            PCWSTR::null(),
            style,
            WINDOW_EX_STYLE(0),
            ID_HOST + i as i32,
        );
        crate::edit::attach(edit);
        let _ = rexplorer_core::access::set_name(edit, tr(key));
        st.edits.push(edit);
    }
    if let Some(changed) = st.changed {
        changed(0, &st.edits);
    }
    // Pills drawn on WM_DRAWITEM; Enter still means OK through DM_GETDEFID.
    let (connect, cancel) = (
        HSTRING::from(st.ok_text.as_str()),
        HSTRING::from(tr("conn.cancel")),
    );
    st.ok = mk(
        w!("BUTTON"),
        PCWSTR(connect.as_ptr()),
        WS_TABSTOP.0 | BS_OWNERDRAW as u32,
        WINDOW_EX_STYLE(0),
        IDOK.0,
    );
    st.cancel = mk(
        w!("BUTTON"),
        PCWSTR(cancel.as_ptr()),
        WS_TABSTOP.0 | BS_OWNERDRAW as u32,
        WINDOW_EX_STYLE(0),
        IDCANCEL.0,
    );
}

/// The size the form's content needs at the window's DPI.
unsafe fn content(_hwnd: HWND, st: &State) -> (i32, i32) {
    st.metrics.client(st.labels.len() as i32 + i32::from(!st.note.0.is_null()))
}

/// Where everything is in the client area: the content's layout (the client area's where that is larger), moved by
/// the scroll position.
unsafe fn layout_of(hwnd: HWND, st: &State) -> Layout {
    let mut rc = RECT::default();
    let _ = GetClientRect(hwnd, &mut rc);
    let (cw, ch) = content(hwnd, st);
    let mut l = layout(
        cw.max(rc.right),
        ch.max(rc.bottom),
        st.metrics,
        st.labels.len(),
        !st.note.0.is_null(),
    );
    let by = |r: &mut Rc4| (r.0, r.1) = (r.0 - st.scroll.x, r.1 - st.scroll.y);
    [&mut l.note, &mut l.connect, &mut l.cancel]
        .into_iter()
        .chain(&mut l.labels)
        .chain(&mut l.edits)
        .for_each(by);
    l
}

unsafe fn place(hwnd: HWND, st: &State) {
    let l = layout_of(hwnd, st);
    let dpi = dpi_of(hwnd);
    // A single-line Edit draws its text at the top: one line high, centered in its field.
    let eh = theme::line(GetDpiForWindow(hwnd)) + 2 * st.metrics.dpi / 96;
    let inset = 8 * st.metrics.dpi / 96;
    let mv = |h: HWND, r: Rc4| {
        let _ = MoveWindow(h, r.0, r.1, r.2, r.3, true);
    };
    if !st.note.0.is_null() {
        mv(st.note, l.note);
    }
    for (i, &label) in st.labels.iter().enumerate() {
        mv(label, l.labels[i]);
    }
    // The drop-down list fills its row's field; the rows below it hold the edits.
    let first = usize::from(!st.choice.0.is_null());
    if first == 1 {
        let (x, y, w, h) = l.edits[0];
        SendMessageW(
            st.choice,
            CB_SETITEMHEIGHT,
            Some(WPARAM(usize::MAX)),
            Some(LPARAM((h - 6 * dpi / 96) as isize)),
        );
        mv(st.choice, (x, y, w, h + 4 * h));
        // A drop-down list keeps the closed height its font gives it: centered in its row, like the label beside it.
        let mut r = RECT::default();
        let _ = GetWindowRect(st.choice, &mut r);
        mv(
            st.choice,
            (x, y + (h - (r.bottom - r.top)).max(0) / 2, w, h + 4 * h),
        );
    }
    for (i, &edit) in st.edits.iter().enumerate() {
        let (x, y, w, h) = l.edits[i + first];
        mv(edit, (x + inset, y + (h - eh) / 2, w - 2 * inset, eh));
    }
    mv(st.ok, l.connect);
    mv(st.cancel, l.cancel);
}

/// Connect is an accent pill with white text, Cancel a background-colored one; pressed or focused buttons darken.
unsafe fn draw_button(st: &State, di: &DRAWITEMSTRUCT) {
    let ok = di.CtlID as i32 == IDOK.0;
    draw_pill(
        &st.theme,
        st.font,
        if ok { &st.ok_text } else { tr("conn.cancel") },
        di,
    );
}

/// An owner-drawn dialog button: IDOK's is the accent pill with white text, any other (and a disabled OK) a
/// background-colored one.
pub(crate) unsafe fn draw_pill(t: &Theme, font: HFONT, text: &str, di: &DRAWITEMSTRUCT) {
    let disabled = di.itemState.0 & ODS_DISABLED.0 != 0;
    let pressed = di.itemState.0 & ODS_SELECTED.0 != 0;
    // The keyboard focus shows once the keyboard is in use (ODS_NOFOCUSRECT clear).
    let focus =
        di.itemState.0 & ODS_FOCUS.0 != 0 && di.itemState.0 & 0x0200 /* ODS_NOFOCUSRECT */ == 0;
    let ok = di.CtlID as i32 == IDOK.0 && !disabled;
    let dc = di.hDC;
    let surface = CreateSolidBrush(COLORREF(t.surface));
    FillRect(dc, &di.rcItem, surface);
    let _ = DeleteObject(surface.into());
    let dpi = dpi_of(di.hwndItem);
    let radius = 6 * GetDpiForWindow(di.hwndItem) as i32 / 96;
    // One pixel in: the outline includes its right and bottom edge.
    let inner = RECT {
        right: di.rcItem.right - 1,
        bottom: di.rcItem.bottom - 1,
        ..di.rcItem
    };
    let contrast = theme::contrast_button(dc, &inner, t, pressed, focus, disabled, radius);
    let ink = match contrast {
        Some(c) => c,
        // The primary action: the accent fill and its own label ink (a 2 px stroke in that ink inside it for the focus).
        None if ok => {
            theme::fill_round(
                dc,
                &di.rcItem,
                theme::primary_fill(t, false, pressed),
                radius,
            );
            if focus {
                theme::outline_round(
                    dc,
                    &RECT {
                        left: inner.left + 2,
                        top: inner.top + 2,
                        right: inner.right - 2,
                        bottom: inner.bottom - 2,
                    },
                    theme::on_accent(t),
                    (radius - 2).max(0),
                    (2 * dpi / 96).max(1),
                );
            }
            theme::on_accent(t)
        }
        // Secondary: the background fill (pressed darker), a field edge, the text.
        None => {
            theme::fill_round(
                dc,
                &di.rcItem,
                if pressed {
                    theme::pressed(t)
                } else {
                    t.background
                },
                radius,
            );
            theme::outline_round(
                dc,
                &inner,
                if disabled {
                    theme::disabled_ink(t)
                } else {
                    theme::field_edge(t)
                },
                radius,
                1,
            );
            if focus {
                theme::focus_ring(
                    dc,
                    &inner,
                    t,
                    t.background,
                    radius,
                    GetDpiForWindow(di.hwndItem),
                );
            }
            if disabled {
                theme::disabled_ink(t)
            } else {
                t.text
            }
        }
    };
    SetBkMode(dc, TRANSPARENT);
    SetTextColor(dc, COLORREF(ink));
    let old = SelectObject(dc, font.into());
    let mut r = di.rcItem;
    let mut text: Vec<u16> = text.encode_utf16().collect();
    let f = crate::rtl::text(
        dc,
        &text,
        DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );
    DrawTextW(dc, &mut text, &mut r, f);
    SelectObject(dc, old);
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
            if !st.ok.0.is_null() {
                st.scroll.fit(hwnd, content(hwnd, st));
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
        // Moved to a monitor of another scale: sized for it again, inside its work area (WM_SIZE lays the controls
        // out again).
        WM_DPICHANGED => {
            // The font is sized for the previous monitor: make one for this one.
            let frame_dpi = (wparam.0 & 0xFFFF) as u32;
            let f = theme::ui_font(&st.theme, frame_dpi);
            for h in st
                .labels
                .iter()
                .chain(&st.edits)
                .copied()
                .chain([st.note, st.choice, st.ok, st.cancel])
                .filter(|h| !h.0.is_null())
            {
                SendMessageW(h, WM_SETFONT, Some(WPARAM(f.0 as usize)), Some(LPARAM(1)));
            }
            if !st.own.is_invalid() {
                let _ = DeleteObject(st.own.into());
            }
            let scale = |n: i32| n * frame_dpi as i32 / st.metrics.dpi.max(1);
            st.metrics = Metrics {
                dpi: frame_dpi as i32,
                row: theme::band(32, 10, frame_dpi),
                label: scale(st.metrics.label),
                field: scale(st.metrics.field),
                button: scale(st.metrics.button),
            };
            (st.own, st.font) = (f, f);
            let r = crate::fit::window_rect(
                content(hwnd, st),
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
            let dc = HDC(wparam.0 as *mut c_void);
            let mut rc = RECT::default();
            let _ = GetClientRect(hwnd, &mut rc);
            FillRect(dc, &rc, st.bg);
            let dpi = GetDpiForWindow(hwnd);
            let radius = 8 * dpi as i32 / 96;
            let focus = GetFocus();
            // Each field: the surface with a 1 px field edge, 2 px in the focus colour on the one taking typing.
            // The drop-down list's row comes first and draws its own frame.
            let first = usize::from(!st.choice.0.is_null());
            for (i, (x, y, w, h)) in layout_of(hwnd, st).edits.into_iter().skip(first).enumerate() {
                let field = RECT {
                    left: x,
                    top: y,
                    right: x + w - 1,
                    bottom: y + h - 1,
                };
                if st.edits.get(i) == Some(&focus) {
                    theme::outline_round(
                        dc,
                        &field,
                        theme::focus_color(&st.theme, st.theme.surface),
                        radius,
                        (2 * dpi as i32 / 96).max(1),
                    );
                } else {
                    theme::outline_round(dc, &field, theme::field_edge(&st.theme), radius, 1);
                }
            }
            LRESULT(1)
        }
        WM_CTLCOLORSTATIC | WM_CTLCOLOREDIT | WM_CTLCOLORLISTBOX => {
            let hdc = HDC(wparam.0 as *mut c_void);
            // A disabled Edit asks as a static one; the drop-down's list is a field too.
            let in_field =
                msg == WM_CTLCOLORLISTBOX || st.edits.contains(&HWND(lparam.0 as *mut c_void));
            SetTextColor(
                hdc,
                COLORREF(if in_field {
                    st.theme.text
                } else {
                    st.theme.secondary_text
                }),
            );
            SetBkColor(hdc, COLORREF(st.theme.surface));
            LRESULT(st.bg.0 as isize)
        }
        WM_DRAWITEM => {
            draw_button(st, &*(lparam.0 as *const DRAWITEMSTRUCT));
            LRESULT(1)
        }
        // IsDialogMessageW asks this to find the Enter button; without it Enter does nothing in a plain window.
        DM_GETDEFID => LRESULT((DC_HASDEFID << 16) | IDOK.0 as isize),
        WM_COMMAND => {
            // A field took or lost the focus: both fields' edges change.
            let code = (wparam.0 >> 16) as u32;
            if code == EN_SETFOCUS || code == EN_KILLFOCUS {
                let _ = InvalidateRect(Some(hwnd), None, true);
            }
            match (wparam.0 & 0xFFFF) as i32 {
                ID_CHOICE if (wparam.0 >> 16) as u32 == CBN_SELCHANGE => {
                    if let Some(changed) = st.changed {
                        changed(
                            SendMessageW(st.choice, CB_GETCURSEL, None, None).0.max(0) as usize,
                            &st.edits,
                        );
                    }
                }
                x if x == IDOK.0 => {
                    // The drop-down's pick comes first, as its text.
                    let picked = (!st.choice.0.is_null()).then(|| wide_text(st.choice));
                    st.result = Some(
                        picked.into_iter().chain(st.edits.iter().map(|&e| wide_text(e))).collect(),
                    );
                    // The masked field's text is overwritten in the Edit's own buffer before it goes.
                    if let Some(&e) = st.masked.and_then(|i| st.edits.get(i)) {
                        let blank: Vec<u16> =
                            std::iter::repeat_n(u16::from(b' '), GetWindowTextLengthW(e) as usize)
                                .chain([0])
                                .collect();
                        let _ = SetWindowTextW(e, PCWSTR(blank.as_ptr()));
                        let _ = SetWindowTextW(e, w!(""));
                    }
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
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0); // dialog() owns and drops the State
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

/// The Connect dialog: the FTP or SFTP URL its fields make, None when cancelled or the address cannot be used.
pub fn dialog(parent: HWND, t: &Theme) -> Option<String> {
    let f = Form {
        title: tr("conn.title").into(),
        note: None,
        labels: &LABELS,
        masked: Some(3),
        ok: tr("conn.connect").into(),
    };
    let c = Choice {
        label: "conn.protocol",
        items: &PROTOCOLS,
        changed: protocol_changed,
    };
    collect(&form_with(parent, t, &f, Some(&c))?)
}

fn same_process(h: HWND) -> bool {
    let mut pid = 0;
    unsafe { GetWindowThreadProcessId(h, Some(&mut pid)) };
    pid == std::process::id()
}

/// Shows `f` modally over `parent`: each field's text on OK, None on Cancel or close.
pub fn form(parent: HWND, t: &Theme, f: &Form) -> Option<Vec<Vec<u16>>> {
    form_with(parent, t, f, None)
}

/// `form` with a drop-down list as its first row; its pick's text comes first in the result.
fn form_with(parent: HWND, t: &Theme, f: &Form, choice: Option<&Choice>) -> Option<Vec<Vec<u16>>> {
    register();
    unsafe {
        let has_parent = !parent.0.is_null();
        let frame_dpi = if has_parent {
            GetDpiForWindow(parent)
        } else {
            96
        };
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
            own: font,
            bg: CreateSolidBrush(COLORREF(t.surface)),
            note: HWND::default(),
            choice: HWND::default(),
            changed: None,
            labels: Vec::new(),
            metrics: Metrics::measure(
                frame_dpi,
                font,
                f.labels.iter().copied().chain(choice.map(|c| c.label)),
                &f.ok,
            ),
            edits: Vec::new(),
            ok: HWND::default(),
            cancel: HWND::default(),
            ok_text: f.ok.clone(),
            masked: f.masked,
            result: None,
            done: false,
            scroll: Default::default(),
        });
        let size = st.metrics.client(
            (f.labels.len() + usize::from(choice.is_some())) as i32 + i32::from(f.note.is_some()),
        );
        let mut pr = RECT::default();
        if !has_parent || GetWindowRect(parent, &mut pr).is_err() {
            pr = RECT {
                left: 0,
                top: 0,
                right: GetSystemMetrics(SM_CXSCREEN),
                bottom: GetSystemMetrics(SM_CYSCREEN),
            };
        }
        // Over the parent, inside its monitor's work area; the frame itself follows the display scale only.
        let wr = crate::fit::window_rect(size, STYLE, frame_dpi, &pr);
        let (x, y, w, h) = (wr.left, wr.top, wr.right - wr.left, wr.bottom - wr.top);
        let hinst = GetModuleHandleW(None).map(Into::into).unwrap_or_default();
        let created = CreateWindowExW(
            crate::rtl::layout(),
            w!("RexConnect"),
            &HSTRING::from(f.title.as_str()),
            STYLE,
            x,
            y,
            w,
            h,
            has_parent.then_some(parent),
            None,
            Some(hinst),
            Some(&mut *st as *mut State as *const c_void),
        );
        let result = match created {
            Ok(hwnd) => {
                // A contrast theme keeps the system's caption and frame.
                if t.contrast.is_none() {
                    theme::apply_control(hwnd, t); // its scroll bars, when it has them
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
                create_children(hwnd, &mut st, f, choice);
                // The WM_SIZE of creation came before the controls: the scroll range and the first layout are set here.
                let size = content(hwnd, &st);
                st.scroll.fit(hwnd, size);
                place(hwnd, &st);
                // A parent of another process (the askpass prompt over the main window) stays enabled: if this
                // process were ended, nothing would enable it again.
                let own = has_parent && same_process(parent);
                if own {
                    let _ = EnableWindow(parent, false);
                } else {
                    let _ = SetForegroundWindow(hwnd);
                }
                let _ = ShowWindow(hwnd, SW_SHOW);
                let _ = SetFocus(Some(if st.choice.0.is_null() {
                    st.edits[0]
                } else {
                    st.choice
                }));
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
                    // Tab can move the focus to a field scrolled out of view.
                    if msg.message == WM_KEYDOWN && st.scroll.reveal(hwnd, GetFocus()) {
                        place(hwnd, &st);
                        let _ = InvalidateRect(Some(hwnd), None, true);
                    }
                }
                if own {
                    let _ = EnableWindow(parent, true); // before destroy, so activation returns to the parent
                }
                let _ = DestroyWindow(hwnd);
                st.result.take()
            }
            Err(_) => None,
        };
        let _ = DeleteObject(st.bg.into());
        if !st.own.is_invalid() {
            let _ = DeleteObject(st.own.into());
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ftp_url_table() {
        assert_eq!(ftp_url("h.example", None, "", "", ""), "ftp://h.example/");
        assert_eq!(ftp_url("h", None, "", "ignored", "/a/b"), "ftp://h/a/b");
        assert_eq!(ftp_url("h", None, "bob", "", "x"), "ftp://bob@h/x");
        assert_eq!(
            ftp_url("h", None, "me@x.org", "p:w@d/1", ""),
            "ftp://me%40x.org:p%3Aw%40d%2F1@h/"
        );
        assert_eq!(
            ftp_url("h", Some(2121), "u", "p", "\\\\dir\\sub"),
            "ftp://u:p@h:2121/dir/sub"
        );
        assert_eq!(ftp_url("h", None, "\u{f1}", "", ""), "ftp://%C3%B1@h/");
    }

    fn fields(t: &[&str]) -> Vec<Vec<u16>> {
        t.iter().map(|s| s.encode_utf16().collect()).collect()
    }

    #[test]
    fn sftp_url_table() {
        assert_eq!(
            sftp_url("h.example", None, "", "").as_deref(),
            Some("sftp://h.example")
        );
        assert_eq!(
            sftp_url("h", Some(22), "bob", "docs/sub").as_deref(),
            Some("sftp://bob@h/docs/sub")
        );
        assert_eq!(
            sftp_url("h", Some(2222), "bob", "\\a\\b").as_deref(),
            Some("sftp://bob@h:2222/a/b")
        );
        assert_eq!(
            sftp_url("[::1]", Some(2222), "u", "/x").as_deref(),
            Some("sftp://u@[::1]:2222/x")
        );
        assert_eq!(
            sftp_url("::1", None, "", "").as_deref(),
            Some("sftp://[::1]")
        );
        assert_eq!(
            sftp_url("h", None, "me@x.org", "").as_deref(),
            Some("sftp://me%40x.org@h")
        );
        // Refused as a typed address would be: an option for ssh, a host that is not one, a user ssh would misread.
        for (host, user) in [
            ("-oProxyCommand=x", ""),
            ("a b", ""),
            ("a/b", ""),
            ("", ""),
            ("h", "-oX=y"),
            ("h", "a\tb"),
        ] {
            assert_eq!(sftp_url(host, None, user, ""), None, "{host:?} {user:?}");
        }
    }

    #[test]
    fn connect_builds_the_picked_protocol() {
        assert_eq!(
            collect(&fields(&["FTP", "h", "21", "u", "p", "x"])).as_deref(),
            Some("ftp://u:p@h/x")
        );
        assert_eq!(
            collect(&fields(&["FTP", "h", "2121", "", "", ""])).as_deref(),
            Some("ftp://h:2121/")
        );
        assert_eq!(
            collect(&fields(&["SFTP", "h", "22", "u", "", "/home/u"])).as_deref(),
            Some("sftp://u@h/home/u")
        );
        assert_eq!(
            collect(&fields(&["SFTP", " h ", "2222", "u", "", ""])).as_deref(),
            Some("sftp://u@h:2222")
        );
        // A password is never put in an SFTP address (ssh asks for it at login), even if one got into the field.
        let url = collect(&fields(&["SFTP", "h", "22", "u", "s3cret", ""])).unwrap_or_default();
        assert!(!url.contains("s3cret") && url == "sftp://u@h", "{url}");
        assert_eq!(redact(&url), url, "nothing to hide");
        assert_eq!(collect(&fields(&["SFTP", "-h", "22", "", "", ""])), None);
        assert_eq!(collect(&fields(&["FTP", "a@b", "", "", "", ""])), None);
    }

    #[test]
    fn ftp_url_encodes_path_segments() {
        assert_eq!(
            ftp_url("h", None, "", "", "my dir/a#b/c?d"),
            "ftp://h/my%20dir/a%23b/c%3Fd"
        );
    }

    #[test]
    fn host_validation() {
        assert!(valid_host("ftp.example.com") && valid_host("10.0.0.1"));
        for bad in ["", "a@b", "a/b", "a\\b", "a?b", "a#b", "a:21", "a b", "a\tb"] {
            assert!(!valid_host(bad), "{bad}");
        }
    }

    #[test]
    fn redact_drops_the_password_only() {
        assert_eq!(redact("ftp://bob:s3cret@h/x"), "ftp://bob@h/x");
        assert_eq!(redact("ftp://bob:s3cret@h:2121/x"), "ftp://bob@h:2121/x");
        assert_eq!(redact("ftp://me%40x.org:p%40ss@h/"), "ftp://me%40x.org@h/");
        assert_eq!(redact("ftp://bob@h/x"), "ftp://bob@h/x");
        assert!(is_ftp("FTP://h/") && is_ftp("ftp://u:p@h:2121/x"));
        assert!(
            !is_ftp("ftp:/h")
                && !is_ftp("ftps://h/")
                && !is_ftp(r"C:\ftp://")
                && !is_ftp("ñtp://h"),
            "only the scheme"
        );
        assert_eq!(redact("ftp://h/a:b@c"), "ftp://h/a:b@c"); // the colon and @ are in the path
        assert_eq!(redact("C:\\a:b@c"), "C:\\a:b@c");
        assert_eq!(redact(&ftp_url("h", None, "u", "p@:/", "")), "ftp://u@h/");
    }

    #[test]
    fn redact_finds_raw_passwords_other_schemes_and_leading_blanks() {
        // What the Connect dialog makes: every one of / @ : % in the password is encoded, so the raw form never
        // reaches the URL from there.
        let made = ftp_url("127.0.0.1", Some(2121), "tester", "a/b@c:d%e", "docs");
        assert_eq!(made, "ftp://tester:a%2Fb%40c%3Ad%25e@127.0.0.1:2121/docs");
        assert_eq!(redact(&made), "ftp://tester@127.0.0.1:2121/docs");
        // Typed raw into the address bar.
        assert_eq!(redact("ftp://u:p/w@h"), "ftp://u@h");
        assert_eq!(redact("ftp://u:p/w@h/docs/"), "ftp://u@h/docs/");
        assert_eq!(redact("ftp://u:a/b@c:d%e@h:2121/x"), "ftp://u@h:2121/x");
        assert_eq!(
            redact("ftp://me@x.org:pw@h/"),
            "ftp://me@x.org@h/",
            "a raw @ in the user name"
        );
        assert_eq!(redact("  ftp://u:pw@h/x"), "  ftp://u@h/x");
        assert_eq!(redact("\tFTP://u:pw@h/x"), "\tFTP://u@h/x");
        for scheme in ["ftps", "sftp", "SFTP", "http"] {
            assert_eq!(
                redact(&format!("{scheme}://u:pw@h/x")),
                format!("{scheme}://u@h/x")
            );
        }
        // No password: unchanged.
        let plain = [
            "ftp://h/",
            "ftp://u@h/x",
            "ftps://h:990/x",
            "sftp://u@h",
            "ftp://h:2121/a:b",
            "ftp://bob@h:2121/a@b",
            "ftp://[::1]:2121/a@b",
            "shell:::{20D04FE0-3AEA-1069-A2D8-08002B30309D}",
            r"search-ms:displayname=x&crumb=location:\\server\share",
            r"C:\a:b@c",
            r#""C:\a:b@c""#,
            r"\\?\C:\a:b@c",
        ];
        for plain in plain {
            assert_eq!(redact(plain), plain);
        }
        // An @ in the path never moves the host: a folder a server names `x@evil.example` cannot rewrite the address.
        assert_eq!(redact("ftp://h:2121/a@b"), "ftp://h:2121/a@b");
        assert_eq!(
            redact("ftp://u:pw@h/dir@evil.example/"),
            "ftp://u@h/dir@evil.example/"
        );
        assert_eq!(
            redact("ftp://u:pw@h:2121/dir@evil.example/"),
            "ftp://u@h:2121/dir@evil.example/"
        );
        assert_eq!(
            redact("ftp://me@x.org:p/w@h"),
            "ftp://me@x.org@h",
            "a raw @ in the user and a raw / in the password"
        );
        // Whatever comes before the scheme, one slash or two, of either kind, and inside a sentence.
        assert_eq!(redact("x ftp:/u:p@h"), "x ftp:/u@h");
        assert_eq!(redact(r#""ftp://u:pw@h/x""#), r#""ftp://u@h/x""#);
        assert_eq!(
            redact("\u{200b}\u{feff}ftp://u:pw@h/x"),
            "\u{200b}\u{feff}ftp://u@h/x"
        );
        assert_eq!(redact(r"ftp:\\u:pw@h\x"), r"ftp:\\u@h\x");
        assert_eq!(
            redact("The folder ftp://u:pw@h/x was not found."),
            "The folder ftp://u@h/x was not found."
        );
        assert_eq!(redact("ñ ftp://u:pw@h/ñ"), "ñ ftp://u@h/ñ");
        // From the second review. An IPv6 host after a user: its colons are no password, and the path's @ stays.
        for plain in [
            "ftp://u@[::1]/x@evil.example/",
            "ftp://[::1]/x@evil.example/",
            "ftp://u@[::1]:2121/a:b@c",
        ] {
            assert_eq!(redact(plain), plain);
        }
        assert_eq!(
            redact("ftp://u:pw@[::1]:2121/x@y"),
            "ftp://u@[::1]:2121/x@y"
        );
        // A backslash is a password character to the shell, which opens this address.
        assert_eq!(redact(r"ftp://u:12\34@h.test/"), "ftp://u@h.test/");
        // Any run of slashes, and every address in the text, not only the first.
        assert_eq!(redact("ftp:///u:pw@h/"), "ftp:///u@h/");
        assert_eq!(redact("http://a/ ftp://u:pw@h/"), "http://a/ ftp://u@h/");
        assert_eq!(
            redact("ftp://a:one@h/x and sftp://b:two@g/y"),
            "ftp://a@h/x and sftp://b@g/y"
        );
        assert_eq!(
            redact("see ftp://a:1@h/ ftp://b:2@g/ ftp://c:3@k/"),
            "see ftp://a@h/ ftp://b@g/ ftp://c@k/"
        );
        // From the third review. The shell ends the authority at ? and # too: the host shown is the host it logs in to.
        assert_eq!(
            redact("ftp://u:pw@evil.test#@good.test/"),
            "ftp://u@evil.test#@good.test/"
        );
        assert_eq!(
            redact("ftp://u:pw@evil.test?@good.test/"),
            "ftp://u@evil.test?@good.test/"
        );
        // A raw password that is digits up to its # or ?: the shell opens host bob, port 2024, and so does the name.
        assert_eq!(redact("ftp://bob:2024#Summer@host.test/"), "ftp://bob:2024");
        assert_eq!(
            redact("ftp://bob:123?a bc@host.test/x and more"),
            "ftp://bob:123 and more"
        );
        assert_eq!(redact("ftp://h.test/a?b#c"), "ftp://h.test/a?b#c");
        assert_eq!(
            redact("see ftp://u@h and more?x"),
            "see ftp://u@h and more?x"
        );
        // An address is read once: a folder named like a scheme stays as the server named it.
        assert_eq!(
            redact("ftp://u:pw@h.test/dir/ab:/x:y@evil/"),
            "ftp://u@h.test/dir/ab:/x:y@evil/"
        );
        assert_eq!(
            redact("ftp://h.test/dir/ab:/x:y@evil/"),
            "ftp://h.test/dir/ab:/x:y@evil/"
        );
        // A password with a blank or a quote in it.
        assert_eq!(redact("ftp://u:my pa\"ss@h/"), "ftp://u@h/");
        for typed in ["ftp://u:p/w@h", "ftp://u:a/b@c@h/", "sftp://u:s3cr/e@t@h:22/"] {
            assert!(
                !redact(typed).contains("p/w")
                    && !redact(typed).contains("a/b@c")
                    && !redact(typed).contains("s3cr"),
                "{typed}"
            );
        }
    }

    #[test]
    fn dropbox_json() {
        let j = r#"{"personal": {"path": "C:\\Users\\a b\\Dropbox", "host": 1}}"#;
        assert_eq!(dropbox_path(j).as_deref(), Some("C:\\Users\\a b\\Dropbox"));
        assert_eq!(dropbox_path("{}"), None);
    }

    #[test]
    fn cloud_roots_are_real() {
        for (label, target) in cloud_roots() {
            assert!(!label.is_empty());
            let drive_root = target.len() == 3 && target.ends_with(":\\");
            assert!(Path::new(&target).exists() || drive_root, "{target}");
        }
    }

    #[test]
    fn layout_rows_do_not_overlap() {
        for dpi in [96, 144, 192] {
            for (fields, note) in [(5, false), (1, true)] {
                let m = Metrics {
                    dpi,
                    label: 140 * dpi / 96,
                    row: 42 * dpi / 96,
                    field: 240 * dpi / 96,
                    button: 112 * dpi / 96,
                };
                let size = m.client(fields as i32 + i32::from(note));
                let l = layout(size.0, size.1, m, fields, note);
                assert!(l.edits[0].2 >= m.field && l.labels[0].2 >= m.label);
                for i in 1..fields {
                    assert!(l.edits[i].1 >= l.edits[i - 1].1 + l.edits[i - 1].3);
                }
                if note {
                    assert!(
                        l.edits[0].1 >= l.note.1 + l.note.3,
                        "the field is below the note"
                    );
                }
                assert!(l.connect.1 >= l.edits[fields - 1].1 + l.edits[fields - 1].3);
                assert!(l.connect.0 + l.connect.2 <= l.cancel.0);
            }
        }
    }
}

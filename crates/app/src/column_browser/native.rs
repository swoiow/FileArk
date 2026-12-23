//! Passive column controls. Their only output is a coalesced promotion intent;
//! the active Filebox ListView remains the sole command/selection authority.
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use rexplorer_core::i18n::tr;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    ClientToScreen,
    CreateCompatibleDC,
    DeleteDC,
    DeleteObject,
    GdiFlush,
    HFONT,
    InvalidateRect,
    SelectObject,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::SystemServices::{MK_CONTROL, MK_SHIFT};
use windows::Win32::UI::Controls::*;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Shell::{DefSubclassProc, SetWindowSubclass};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{HSTRING, PCWSTR, PWSTR, w};

use super::scan;
use crate::{Theme, theme};

const MAX_COLUMNS: usize = 6;

pub(super) struct Passive {
    pub rect: RECT,
    pub folder: String,
    pub title: String,
    pub token: u64,
    pub preview: Option<Arc<scan::Preview>>,
    pub marker: Option<String>,
}

pub(super) struct Action {
    pub folder: String,
    pub pick: Option<String>,
    pub menu_at: Option<POINT>,
    pub token: u64,
}

/// A single UI-thread-owned latest intent across every passive ListView.
pub(super) enum Intent {
    Promote(Action),
    Scroll(bool),
}

type Pending = Rc<RefCell<Option<Intent>>>;

#[derive(Default)]
struct State {
    bound: Option<Passive>,
    theme: Option<Theme>,
    font: HFONT,
    pending: Pending,
    icons: Option<GenericIcons>,
}

struct Slot {
    host: HWND,
    list: HWND,
    // Stable allocation, independent of the controller and other slots.
    state: Box<RefCell<State>>,
}

#[derive(Clone, Copy)]
struct GenericIcons {
    list: HIMAGELIST,
    folder: i32,
    file: i32,
}

#[derive(Default)]
pub(super) struct Native {
    slots: Vec<Slot>,
    pending: Pending,
    // Shell-owned process-wide system image list; never mutated or freed.
    icons: Option<GenericIcons>,
    icons_initialized: bool,
    padded: Option<GenericIcons>,
    padded_size: Option<(i32, i32)>,
    /// An allocation failure is not a valid size; throttle retries of this same request.
    padded_retry: Option<((i32, i32), std::time::Instant)>,
}

fn needs_padded_icons(
    valid: Option<(i32, i32)>,
    retry: Option<((i32, i32), std::time::Instant)>,
    requested: (i32, i32),
    now: std::time::Instant,
) -> bool {
    valid != Some(requested) && !retry.is_some_and(|(failed, at)| failed == requested && now < at)
}

/// Match Details' row-height image geometry with just two immutable images.
/// If GDI allocation/draw fails, discard the incomplete list.
unsafe fn padded_icons(source: GenericIcons, w: i32, h: i32) -> Option<GenericIcons> {
    let list = ImageList_Create(w, h, ILC_COLOR32, 2, 1);
    if list.is_invalid() {
        return None;
    }
    let result = (|| {
        for (expected, index) in [source.folder, source.file].into_iter().enumerate() {
            let (bmp, _) = crate::views::dib(w, h)?;
            let dc = CreateCompatibleDC(None);
            if dc.is_invalid() {
                let _ = DeleteObject(bmp.into());
                return None;
            }
            let old = SelectObject(dc, bmp.into());
            let ok = !old.is_invalid()
                && ImageList_DrawEx(
                    source.list,
                    index,
                    dc,
                    0,
                    (h - w) / 2,
                    w,
                    w,
                    COLORREF(CLR_NONE as u32),
                    COLORREF(CLR_NONE as u32),
                    ILD_TRANSPARENT | ILD_PRESERVEALPHA | ILD_SCALE,
                )
                .as_bool();
            let _ = GdiFlush();
            if !old.is_invalid() {
                SelectObject(dc, old);
            }
            let _ = DeleteDC(dc);
            let added = if ok {
                ImageList_Add(list, bmp, None)
            } else {
                -1
            };
            let _ = DeleteObject(bmp.into());
            if added != expected as i32 {
                return None;
            }
        }
        Some(GenericIcons {
            list,
            folder: 0,
            file: 1,
        })
    })();
    if result.is_none() {
        let _ = ImageList_Destroy(Some(list));
    }
    result
}

fn marker_row(p: &Passive) -> Option<usize> {
    let marker = p.marker.as_ref()?;
    p.preview.as_ref()?.rows.iter().position(|r| &r.path == marker)
}

fn count(p: &Passive) -> usize {
    p.preview.as_ref().map_or(1, |v| v.rows.len().max(1))
}

fn label(p: &Passive, i: usize) -> String {
    if let Some(r) = p.preview.as_ref().and_then(|v| v.rows.get(i)) {
        let prefix = if p.marker.as_ref() == Some(&r.path) {
            "›  "
        } else if r.folder {
            "▸  "
        } else {
            "    "
        };
        format!("{prefix}{}", r.name)
    } else if i != 0 {
        String::new()
    } else {
        tr(match p.preview.as_ref() {
            None => "column.loading",
            Some(v) if v.error => "column.error",
            Some(v) if v.truncated => "column.partial",
            Some(_) => "column.empty",
        })
        .to_string()
    }
}

fn title(p: &Passive) -> String {
    match p.preview.as_ref() {
        Some(v) if v.error => format!("{} · {}", p.title, tr("column.error")),
        Some(v) if v.truncated => format!("{} · {}", p.title, tr("column.partial")),
        _ => p.title.clone(),
    }
}

unsafe fn write_text(dst: PWSTR, capacity: i32, s: &str) {
    if dst.is_null() || capacity <= 0 {
        return;
    }
    let mut n = 0;
    for c in s.chars() {
        let mut pair = [0u16; 2];
        let units = c.encode_utf16(&mut pair);
        if n + units.len() >= capacity as usize {
            break;
        }
        std::ptr::copy_nonoverlapping(units.as_ptr(), dst.0.add(n), units.len());
        n += units.len();
    }
    *dst.0.add(n) = 0;
}

unsafe extern "system" fn host_proc(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
    _: usize,
    data: usize,
) -> LRESULT {
    if msg == WM_NOTIFY && lp.0 != 0 {
        let hdr = &*(lp.0 as *const NMHDR);
        if hdr.code == LVN_GETDISPINFOW {
            let di = &mut *(lp.0 as *mut NMLVDISPINFOW);
            let state = &*(data as *const RefCell<State>);
            let s = state.borrow();
            let row = usize::try_from(di.item.iItem).ok();
            let entry = row.and_then(|i| s.bound.as_ref()?.preview.as_ref()?.rows.get(i));
            if di.item.mask.contains(LVIF_TEXT) {
                let text = match (s.icons, entry) {
                    (Some(_), Some(r)) => {
                        if s.bound.as_ref().and_then(|p| p.marker.as_ref()) == Some(&r.path) {
                            format!("›  {}", r.name)
                        } else {
                            r.name.clone()
                        }
                    }
                    _ => s
                        .bound
                        .as_ref()
                        .map_or_else(String::new, |p| label(p, di.item.iItem.max(0) as usize)),
                };
                write_text(di.item.pszText, di.item.cchTextMax, &text);
            }
            if di.item.mask.contains(LVIF_IMAGE) {
                di.item.iImage = match (s.icons, entry) {
                    (Some(icons), Some(r)) => {
                        if r.folder {
                            icons.folder
                        } else {
                            icons.file
                        }
                    }
                    _ => I_IMAGENONE,
                };
            }
            return LRESULT(0);
        }
        if hdr.code == NM_CUSTOMDRAW {
            let cd = &mut *(lp.0 as *mut NMLVCUSTOMDRAW);
            return LRESULT(match cd.nmcd.dwDrawStage {
                CDDS_PREPAINT => {
                    let state = &*(data as *const RefCell<State>);
                    let s = state.borrow();
                    if let Some(t) = s.theme.as_ref() {
                        // Own the row background: text paints transparent
                        // over it, so the marker fill can inset like the
                        // sidebar's current row instead of flooding the row.
                        theme::fill_round(cd.nmcd.hdc, &cd.nmcd.rc, t.surface, 0);
                    }
                    CDRF_NOTIFYITEMDRAW as isize
                }
                CDDS_ITEMPREPAINT => {
                    let state = &*(data as *const RefCell<State>);
                    let s = state.borrow();
                    let marked = s.bound.as_ref().is_some_and(|p| {
                        let row = p.preview.as_ref().and_then(|v| v.rows.get(cd.nmcd.dwItemSpec));
                        row.is_some_and(|r| p.marker.as_ref() == Some(&r.path))
                    });
                    if let Some(t) = s.theme.as_ref() {
                        // Path membership is current-location semantics (the
                        // sidebar current family), not hover and not business
                        // selection: selection fill at the shared 2/1 DIP
                        // row inset, plus an outline in a contrast theme
                        // where the fill alone must not carry the state.
                        cd.clrTextBk = COLORREF(CLR_NONE as u32);
                        cd.clrText = COLORREF(if marked {
                            theme::on_selection(t, t.text)
                        } else {
                            t.text
                        });
                        if marked {
                            let dpi = GetDpiForWindow(hdr.hwndFrom);
                            let r = cd.nmcd.rc;
                            let inner = crate::ui::row_highlight_rect(r, r, dpi, false);
                            let fill = theme::row_fill(t, t.surface, true, false, None);
                            theme::paint_row_fill(
                                cd.nmcd.hdc,
                                &inner,
                                t,
                                t.surface,
                                fill,
                                true,
                                false,
                                dpi,
                            );
                            if t.contrast.is_some() {
                                theme::outline_round(
                                    cd.nmcd.hdc,
                                    &inner,
                                    theme::focus_color(t, fill),
                                    0,
                                    (dpi as i32 / 96).max(1),
                                );
                            }
                        }
                    }
                    CDRF_NEWFONT as isize
                }
                _ => CDRF_DODEFAULT as isize,
            });
        }
        // Never forward passive notifications to the outer main window.
        return LRESULT(0);
    }
    DefSubclassProc(hwnd, msg, wp, lp)
}

/// Physical direction; the controller maps it to logical direction for RTL.
fn column_wheel(msg: u32, wp: WPARAM) -> Option<bool> {
    if wp.0 & MK_CONTROL.0 as usize != 0 {
        return None;
    }
    let delta = (wp.0 >> 16) as i16;
    if delta == 0 {
        return None;
    }
    match msg {
        WM_MOUSEHWHEEL => Some(delta > 0),
        WM_MOUSEWHEEL if wp.0 & MK_SHIFT.0 as usize != 0 => Some(delta < 0),
        _ => None,
    }
}

unsafe fn wake_parent(hwnd: HWND) -> bool {
    let Ok(parent) = GetParent(hwnd).and_then(|host| GetParent(host)) else {
        return false;
    };
    PostMessageW(
        Some(parent),
        crate::column_browser::WM_ACTION,
        WPARAM(0),
        LPARAM(0),
    )
    .is_ok()
        || SetTimer(Some(parent), crate::column_browser::TIMER, 45, None) != 0
}

unsafe fn enqueue(hwnd: HWND, pending: &Pending, intent: Intent) {
    // All native callbacks run on this window's UI thread. A coalesced
    // wake consumes the newest intent, not the highest slot index.
    let wake = pending.borrow_mut().replace(intent).is_none();
    if wake && !wake_parent(hwnd) {
        pending.borrow_mut().take();
    }
}

unsafe extern "system" fn list_proc(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
    _: usize,
    data: usize,
) -> LRESULT {
    if let Some(towards_end) = column_wheel(msg, wp) {
        let state = &*(data as *const RefCell<State>);
        let pending = {
            let s = state.borrow();
            s.bound.is_some().then(|| s.pending.clone())
        };
        if let Some(pending) = pending {
            enqueue(hwnd, &pending, Intent::Scroll(towards_end));
        }
        return LRESULT(0);
    }
    match msg {
        WM_LBUTTONDOWN | WM_RBUTTONUP => {
            let mut hit = LVHITTESTINFO {
                pt: POINT {
                    x: lp.0 as i16 as i32,
                    y: (lp.0 >> 16) as i16 as i32,
                },
                ..Default::default()
            };
            SendMessageW(
                hwnd,
                LVM_HITTEST,
                None,
                Some(LPARAM(&mut hit as *mut _ as isize)),
            );
            let mut screen = hit.pt;
            let menu_at = (msg == WM_RBUTTONUP && ClientToScreen(hwnd, &mut screen).as_bool())
                .then_some(screen);
            let state = &*(data as *const RefCell<State>);
            let next = {
                let s = state.borrow();
                s.bound.as_ref().map(|p| {
                    (
                        s.pending.clone(),
                        Action {
                            folder: p.folder.clone(),
                            token: p.token,
                            menu_at,
                            pick: usize::try_from(hit.iItem)
                                .ok()
                                .and_then(|i| p.preview.as_ref()?.rows.get(i))
                                .map(|r| r.path.clone()),
                        },
                    )
                })
            };
            if let Some((pending, action)) = next {
                enqueue(hwnd, &pending, Intent::Promote(action));
            }
            // No native selection, activation, focus transfer or command.
            LRESULT(0)
        }
        WM_LBUTTONUP | WM_LBUTTONDBLCLK | WM_RBUTTONDOWN | WM_RBUTTONDBLCLK | WM_CONTEXTMENU
        | WM_KEYDOWN | WM_KEYUP | WM_CHAR | WM_SYSKEYDOWN | WM_SYSKEYUP => LRESULT(0),
        _ => DefSubclassProc(hwnd, msg, wp, lp),
    }
}

unsafe fn create(parent: HWND, icons: Option<GenericIcons>, pending: Pending) -> Option<Slot> {
    let state = Box::new(RefCell::new(State {
        icons,
        pending,
        ..State::default()
    }));
    let data = &*state as *const RefCell<State> as usize;
    let instance = GetModuleHandleW(None).ok()?.into();
    let host = CreateWindowExW(
        WINDOW_EX_STYLE(0),
        w!("STATIC"),
        PCWSTR::null(),
        WS_CHILD | WS_CLIPCHILDREN,
        0,
        0,
        0,
        0,
        Some(parent),
        None,
        Some(instance),
        None,
    )
    .ok()?;
    if !SetWindowSubclass(host, Some(host_proc), 1, data).as_bool() {
        let _ = DestroyWindow(host);
        return None;
    }
    let list = match CreateWindowExW(
        WINDOW_EX_STYLE(0),
        WC_LISTVIEWW,
        PCWSTR::null(),
        WS_CHILD
            | WS_VISIBLE
            | WINDOW_STYLE(
                LVS_REPORT | LVS_OWNERDATA | LVS_SINGLESEL | LVS_NOSORTHEADER | LVS_SHAREIMAGELISTS,
            ),
        0,
        0,
        0,
        0,
        Some(host),
        None,
        Some(instance),
        None,
    ) {
        Ok(list) => list,
        Err(_) => {
            let _ = DestroyWindow(host);
            return None;
        }
    };
    if !SetWindowSubclass(list, Some(list_proc), 1, data).as_bool() {
        let _ = DestroyWindow(host);
        return None;
    }
    SendMessageW(
        list,
        LVM_SETEXTENDEDLISTVIEWSTYLE,
        None,
        Some(LPARAM(
            (LVS_EX_FULLROWSELECT | LVS_EX_DOUBLEBUFFER) as isize,
        )),
    );
    if let Some(icons) = icons {
        SendMessageW(
            list,
            LVM_SETIMAGELIST,
            Some(WPARAM(LVSIL_SMALL as usize)),
            Some(LPARAM(icons.list.0)),
        );
    }
    let col = LVCOLUMNW {
        mask: LVCF_WIDTH,
        cx: 1,
        ..Default::default()
    };
    if SendMessageW(
        list,
        LVM_INSERTCOLUMNW,
        Some(WPARAM(0)),
        Some(LPARAM(&col as *const _ as isize)),
    )
    .0 < 0
    {
        let _ = DestroyWindow(host);
        return None;
    }
    let header = HWND(SendMessageW(list, LVM_GETHEADER, None, None).0 as *mut _);
    if !header.is_invalid() {
        SetWindowLongPtrW(
            header,
            GWL_STYLE,
            GetWindowLongPtrW(header, GWL_STYLE) | HDS_NOSIZING as isize,
        );
    }
    Some(Slot { host, list, state })
}

/// The actual client already excludes visible non-client bars. Set the sole
/// Name column from that measurement, then repeat only if native layout changed
/// it (e.g. a vertical bar appears as the item count settles). Never subtract
/// the scrollbar again or preserve an invisible bar's width as a phantom gap.
pub(crate) unsafe fn fit_name_column(list: HWND) {
    for _ in 0..3 {
        let mut client = RECT::default();
        if GetClientRect(list, &mut client).is_err() {
            return;
        }
        let width = (client.right - client.left).max(1);
        if SendMessageW(list, LVM_GETCOLUMNWIDTH, Some(WPARAM(0)), None).0 as i32 == width {
            return;
        }
        if SendMessageW(
            list,
            LVM_SETCOLUMNWIDTH,
            Some(WPARAM(0)),
            Some(LPARAM(width as isize)),
        )
        .0 == 0
        {
            return;
        }
    }
}

impl Native {
    /// All notification callbacks use only the slot state, and the state
    /// borrow is dropped before sending a window message.
    pub(super) unsafe fn sync(
        native: *mut Self,
        parent: HWND,
        cols: Vec<Passive>,
        font: HFONT,
        t: &Theme,
        row_height: i32,
    ) {
        let n = cols.len().min(MAX_COLUMNS);
        if n > 0 && !(*native).icons_initialized {
            (*native).icons_initialized = true;
            // Constant pseudo names, USEFILEATTRIBUTES: no row/disk lookups,
            // no app fallback, no per-column cache or Shell query in paint.
            let (folder_list, folder) = crate::source::type_icon("folder", true);
            let (file_list, file) = crate::source::type_icon("file", false);
            if folder_list != 0 && folder_list == file_list && folder >= 0 && file >= 0 {
                (*native).icons = Some(GenericIcons {
                    list: HIMAGELIST(folder_list as isize),
                    folder,
                    file,
                });
            }
        }
        if n > 0 {
            // The native ListView adds one pixel to the image height, as
            // active Details does. Clamp defensive allocation dimensions.
            let w = crate::layout::small_icon_px(GetDpiForWindow(parent)).min(256);
            let h = (row_height.saturating_sub(1)).clamp(w, 512);
            let requested = (w, h);
            if needs_padded_icons(
                (*native).padded_size,
                (*native).padded_retry,
                requested,
                std::time::Instant::now(),
            ) && let Some(source) = (*native).icons
            {
                if let Some(next) = padded_icons(source, w, h) {
                    (*native).padded_size = Some(requested);
                    (*native).padded_retry = None;
                    let old = (*native).padded.replace(next);
                    // No callbacks observe a freed handle: publish per-slot
                    // indices first, reattach every HWND, then destroy old.
                    let end = (*native).slots.len();
                    for i in 0..end {
                        let slots = &(*native).slots;
                        let Some(slot) = slots.get(i) else {
                            break;
                        };
                        slot.state.borrow_mut().icons = Some(next);
                        let list = slot.list;
                        SendMessageW(
                            list,
                            LVM_SETIMAGELIST,
                            Some(WPARAM(LVSIL_SMALL as usize)),
                            Some(LPARAM(next.list.0)),
                        );
                    }
                    if let Some(old) = old {
                        let _ = ImageList_Destroy(Some(old.list));
                    }
                } else {
                    // Keep the old native list alive, but never claim it satisfies
                    // the requested geometry. Retry on a later sync, not in paint.
                    (*native).padded_retry = Some((
                        requested,
                        std::time::Instant::now() + std::time::Duration::from_millis(250),
                    ));
                }
            }
        }
        while (*native).slots.len() < n {
            let Some(slot) = create(
                parent,
                (*native).padded.or((*native).icons),
                (*native).pending.clone(),
            ) else {
                break;
            };
            (*native).slots.push(slot);
        }
        for (i, p) in cols.into_iter().take(n).enumerate() {
            let slots = &(*native).slots;
            let Some(slot) = slots.get(i) else {
                break;
            };
            let (list, host) = (slot.list, slot.host);
            let rect = p.rect;
            let title = HSTRING::from(title(&p));
            let row_count = count(&p);
            let target_row = marker_row(&p);
            let (new_binding, changed_rows, changed_marker, changed_theme, changed_font) = {
                let mut s = slot.state.borrow_mut();
                let new_binding = s
                    .bound
                    .as_ref()
                    .is_none_or(|old| old.folder != p.folder || old.token != p.token);
                let changed_rows =
                    s.bound.as_ref().is_none_or(|old| match (&old.preview, &p.preview) {
                        (Some(a), Some(b)) => !Arc::ptr_eq(a, b),
                        (None, None) => false,
                        _ => true,
                    });
                let changed_marker = s.bound.as_ref().is_none_or(|old| old.marker != p.marker);
                let changed_theme = s.theme.as_ref() != Some(t);
                if changed_theme {
                    s.theme = Some(t.clone());
                }
                let changed_font = s.font != font;
                s.font = font;
                s.bound = Some(p);
                (
                    new_binding,
                    changed_rows,
                    changed_marker,
                    changed_theme,
                    changed_font,
                )
            };
            let w = (rect.right - rect.left).max(1);
            let h = (rect.bottom - rect.top).max(1);
            let _ = SetWindowPos(
                host,
                None,
                rect.left,
                rect.top,
                w,
                h,
                SWP_NOACTIVATE | SWP_NOZORDER,
            );
            let _ = SetWindowPos(list, None, 0, 0, w, h, SWP_NOACTIVATE | SWP_NOZORDER);
            if changed_theme {
                theme::apply_list(list, t, false);
                for (msg, c) in [
                    (LVM_SETBKCOLOR, t.surface),
                    (LVM_SETTEXTBKCOLOR, t.surface),
                    (LVM_SETTEXTCOLOR, t.text),
                ] {
                    SendMessageW(list, msg, None, Some(LPARAM(c as isize)));
                }
            }
            if changed_font {
                SendMessageW(
                    list,
                    WM_SETFONT,
                    Some(WPARAM(font.0 as usize)),
                    Some(LPARAM(0)),
                );
            }
            let col = LVCOLUMNW {
                mask: LVCF_TEXT,
                pszText: PWSTR(title.as_ptr() as *mut u16),
                ..Default::default()
            };
            SendMessageW(
                list,
                LVM_SETCOLUMNW,
                Some(WPARAM(0)),
                Some(LPARAM(&col as *const _ as isize)),
            );
            if new_binding || changed_rows {
                SendMessageW(
                    list,
                    LVM_SETITEMCOUNT,
                    Some(WPARAM(row_count)),
                    Some(LPARAM(if new_binding {
                        0
                    } else {
                        LVSICF_NOSCROLL as isize
                    })),
                );
            }
            // Active and passive columns consume the same measured client.
            fit_name_column(list);
            if changed_marker || changed_rows || new_binding || changed_font || changed_theme {
                let _ = InvalidateRect(Some(list), None, true);
            }
            let _ = ShowWindow(host, SW_SHOWNA);
            // Only a changed binding/revision/marker may adjust the
            // vertical scroll; a pure geometry refresh keeps it intact.
            if (new_binding || changed_rows || changed_marker)
                && let Some(row) = target_row.or(new_binding.then_some(0))
            {
                SendMessageW(list, LVM_ENSUREVISIBLE, Some(WPARAM(row)), Some(LPARAM(0)));
            }
        }
        Self::hide_from(native, n);
    }

    unsafe fn hide_from(native: *mut Self, start: usize) {
        let end = (*native).slots.len();
        for i in start..end {
            let slots = &(*native).slots;
            let Some(slot) = slots.get(i) else {
                break;
            };
            if slot.state.borrow().bound.is_none() {
                continue;
            }
            let (icons, pending) = {
                let state = slot.state.borrow();
                (state.icons, state.pending.clone())
            };
            slot.state.replace(State {
                icons,
                pending,
                ..State::default()
            });
            let (host, list) = (slot.host, slot.list);
            // Release the slot borrow before notifying either HWND.
            let _ = ShowWindow(host, SW_HIDE);
            SendMessageW(list, LVM_SETITEMCOUNT, Some(WPARAM(0)), None);
        }
    }

    /// Previously solved visible host frames for the parent divider painter.
    pub(super) fn visible_frames(&self) -> Vec<RECT> {
        self.slots
            .iter()
            .filter_map(|slot| slot.state.try_borrow().ok()?.bound.as_ref().map(|p| p.rect))
            .collect()
    }

    pub(super) unsafe fn hide(native: *mut Self) {
        (*native).pending.borrow_mut().take();
        Self::hide_from(native, 0);
    }

    pub(super) unsafe fn take_intent(native: *mut Self) -> Option<Intent> {
        (*native).pending.borrow_mut().take()
    }

    pub(super) unsafe fn destroy(native: *mut Self) {
        (*native).pending.borrow_mut().take();
        let slots = std::mem::take(&mut (*native).slots);
        for slot in slots {
            let _ = DestroyWindow(slot.host);
        }
        if let Some(owned) = (*native).padded.take() {
            let _ = ImageList_Destroy(Some(owned.list));
        }
        (*native).padded_size = None;
        (*native).padded_retry = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn name_column_tracks_native_client_after_count_and_resize() {
        unsafe {
            let icc = INITCOMMONCONTROLSEX {
                dwSize: size_of::<INITCOMMONCONTROLSEX>() as u32,
                dwICC: ICC_LISTVIEW_CLASSES,
            };
            let _ = InitCommonControlsEx(&icc);
            let parent = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("STATIC"),
                PCWSTR::null(),
                WS_OVERLAPPEDWINDOW,
                0,
                0,
                640,
                480,
                None,
                None,
                None,
                None,
            )
            .unwrap();
            let list = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                WC_LISTVIEWW,
                PCWSTR::null(),
                WS_CHILD | WS_VISIBLE | WINDOW_STYLE(LVS_REPORT | LVS_OWNERDATA),
                0,
                0,
                300,
                200,
                Some(parent),
                None,
                None,
                None,
            )
            .unwrap();
            let col = LVCOLUMNW {
                mask: LVCF_WIDTH,
                cx: 50,
                ..Default::default()
            };
            assert_eq!(
                SendMessageW(
                    list,
                    LVM_INSERTCOLUMNW,
                    Some(WPARAM(0)),
                    Some(LPARAM(&col as *const _ as isize))
                )
                .0,
                0
            );
            for (count, width) in [(0, 300), (1000, 300), (1000, 220), (1, 220)] {
                SendMessageW(list, LVM_SETITEMCOUNT, Some(WPARAM(count)), None);
                MoveWindow(list, 0, 0, width, 200, true).unwrap();
                fit_name_column(list);
                let mut client = RECT::default();
                GetClientRect(list, &mut client).unwrap();
                let name = SendMessageW(list, LVM_GETCOLUMNWIDTH, Some(WPARAM(0)), None).0 as i32;
                assert_eq!(name, (client.right - client.left).max(1));
            }
            DestroyWindow(parent).unwrap();
        }
    }

    #[test]
    fn padded_failure_is_not_a_valid_size_and_retries_after_backoff() {
        use std::time::{Duration, Instant};
        let now = Instant::now();
        let old = Some((16, 25));
        let requested = (20, 31);
        let retry = Some((requested, now + Duration::from_millis(250)));
        assert!(needs_padded_icons(old, None, requested, now));
        assert!(!needs_padded_icons(old, retry, requested, now));
        assert!(needs_padded_icons(
            old,
            retry,
            requested,
            now + Duration::from_millis(250)
        ));
        assert!(needs_padded_icons(old, retry, (24, 36), now));
        assert!(!needs_padded_icons(Some(requested), None, requested, now));
    }

    #[test]
    fn horizontal_wheel_is_physical_and_vertical_stays_native() {
        let param = |delta: i16, keys: usize| WPARAM(((delta as u16 as usize) << 16) | keys);
        assert_eq!(column_wheel(WM_MOUSEHWHEEL, param(120, 0)), Some(true));
        assert_eq!(column_wheel(WM_MOUSEHWHEEL, param(-120, 0)), Some(false));
        assert_eq!(
            column_wheel(WM_MOUSEWHEEL, param(-120, MK_SHIFT.0 as usize)),
            Some(true)
        );
        assert_eq!(column_wheel(WM_MOUSEWHEEL, param(120, 0)), None);
        assert_eq!(
            column_wheel(WM_MOUSEHWHEEL, param(120, MK_CONTROL.0 as usize)),
            None
        );
    }
    #[test]
    fn passive_labels_do_not_change_row_identity() {
        let row = scan::Row {
            name: "parent".into(),
            path: "C:\\parent".into(),
            folder: true,
        };
        let mut p = Passive {
            rect: RECT::default(),
            folder: "C:\\".into(),
            title: "C:".into(),
            token: 1,
            preview: Some(Arc::new(scan::Preview {
                rows: vec![row],
                ..Default::default()
            })),
            marker: None,
        };
        assert_eq!(count(&p), 1);
        assert_eq!(marker_row(&p), None);
        assert_eq!(label(&p, 0), "▸  parent");
        p.marker = Some("C:\\parent".into());
        assert_eq!(label(&p, 0), "›  parent");
        assert_eq!(marker_row(&p), Some(0));
        assert_eq!(p.preview.as_ref().unwrap().rows[0].path, "C:\\parent");
    }
    #[test]
    fn owner_data_text_truncates_without_splitting_surrogate_pair() {
        let mut out = [0xffffu16; 3];
        unsafe {
            write_text(PWSTR(out.as_mut_ptr()), 3, "A😀");
        }
        assert_eq!(&out[..2], &[65, 0]);
    }
}

//! This PC and Network as Explorer shows them: This PC's groups and the free-space bar under each drive, and the
//! devices a collector thread finds on the network while the window keeps answering.

use std::collections::{HashMap, HashSet};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use fm_core::com::{ComInit, Pidl};
use fm_core::folder::ShellFolder;
use fm_core::i18n::{tr, trf};
use fm_core::item::ShellItem;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::InvalidateRect;
use windows::Win32::Storage::FileSystem::{GetDiskFreeSpaceExW, GetDriveTypeW};
use windows::Win32::UI::Controls::{LVIR_LABEL, LVM_GETITEMRECT, NMLVCUSTOMDRAW};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Shell::{
    SFBS_FLAGS_TRUNCATE_UNDISPLAYED_DECIMAL_DIGITS,
    StrFormatByteSizeEx,
};
use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, SendMessageW, WM_APP};
use windows::core::{HSTRING, PCWSTR};

use crate::mailbox::Mailbox;
use crate::views::View;
use crate::{App, nav, theme};

pub(crate) const NETWORK: &str = "::{F02C1A0D-BE21-4350-88B0-7367FC96EF3C}";
const DRIVE_REMOTE: u32 = 4;

pub(crate) fn is_this_pc(parsing: &str) -> bool {
    parsing.eq_ignore_ascii_case(crate::ui::THIS_PC)
}

pub(crate) fn is_network(parsing: &str) -> bool {
    parsing.eq_ignore_ascii_case(NETWORK)
}

/// This PC and Network open in Tiles, grouped, until the user chooses otherwise for them.
pub(crate) fn default_view(parsing: &str) -> Option<View> {
    (is_this_pc(parsing) || is_network(parsing)).then_some(View::Tiles)
}

/// `System.ItemTypeText` (This PC's group) and `System.Category` (Network's).
const ITEM_TYPE_TEXT: (u128, u32) = (0xB725F130_47EF_101A_A5F1_02608C9EEBAC, 4);
const CATEGORY: (u128, u32) = (0xD5CDD502_2E9C_101B_9397_08002B2CF9AE, 2);

fn is_key(key: windows::Win32::Foundation::PROPERTYKEY, of: (u128, u32)) -> bool {
    key.fmtid.to_u128() == of.0 && key.pid == of.1
}

/// The shell column a folder with no remembered view groups by: This PC by item type, Network by category.
pub(crate) fn default_group(
    folder: &ShellFolder,
    columns: &[fm_core::folder::Column],
) -> Option<u32> {
    let of = if is_this_pc(&folder.parsing_name) {
        ITEM_TYPE_TEXT
    } else if is_network(&folder.parsing_name) {
        CATEGORY
    } else {
        return None;
    };
    columns
        .iter()
        .map(|c| c.index)
        .find(|&i| folder.column_key(i).is_some_and(|k| is_key(k, of)))
}

/// Whether grouping This PC by shell column `index` is Explorer's drive grouping.
pub(crate) fn is_drive_grouping(folder: &ShellFolder, index: u32) -> bool {
    is_this_pc(&folder.parsing_name)
        && folder.column_key(index).is_some_and(|k| is_key(k, ITEM_TYPE_TEXT))
}

/// Whether grouping Network by shell column `index` is by category (an item without one goes under "Other").
pub(crate) fn is_category_grouping(folder: &ShellFolder, index: u32) -> bool {
    is_network(&folder.parsing_name)
        && folder.column_key(index).is_some_and(|k| is_key(k, CATEGORY))
}

// ---- This PC's groups --------------------------------------------------------------------------

/// Explorer's three groups of This PC, in its order.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum PcGroup {
    Devices,
    NetworkLocations,
    Folders,
}

pub(crate) const PC_GROUP_LABELS: [&str; 3] =
    ["group.pc.devices", "group.pc.network", "group.pc.folders"];

/// The group of an item of This PC. `drive` is the drive type when the parsing name is a drive root; `file_system`
/// is whether the item is a file system folder.
pub(crate) fn pc_group(drive: Option<u32>, file_system: bool, parsing: &str) -> PcGroup {
    match drive {
        Some(DRIVE_REMOTE) => PcGroup::NetworkLocations,
        Some(_) => PcGroup::Devices,
        // A media server or a share by its address; a phone's name starts with \\?\ and stays a device.
        None if (parsing.starts_with(r"\\") && !parsing.starts_with(r"\\?\"))
            || parsing.contains("://")
            || parsing.starts_with("uuid:") =>
        {
            PcGroup::NetworkLocations
        }
        None if file_system && !parsing.starts_with("::") => PcGroup::Folders,
        None => PcGroup::Devices,
    }
}

/// `C:\` for a drive root (any case), else None.
pub(crate) fn drive_root(parsing: &str) -> Option<String> {
    let b = parsing.as_bytes();
    (b.len() == 3 && b[0].is_ascii_alphabetic() && &b[1..] == b":\\")
        .then(|| parsing.to_ascii_uppercase())
}

fn drive_type(root: &str) -> u32 {
    unsafe { GetDriveTypeW(&HSTRING::from(root)) }
}

/// The group of `item` of This PC (reads its attributes: not for the window thread of a slow namespace).
pub(crate) fn group_of(item: &ShellItem) -> PcGroup {
    use windows::Win32::System::SystemServices::SFGAO_FILESYSTEM;
    let parsing = item.parsing_name();
    pc_group(
        drive_root(&parsing).map(|r| drive_type(&r)),
        item.attributes(SFGAO_FILESYSTEM.0) & SFGAO_FILESYSTEM.0 != 0,
        &parsing,
    )
}

// ---- free space --------------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct Space {
    pub total: u64,
    pub free: u64,
}

/// Width of the used part of a bar `width` wide.
pub(crate) fn used_width(s: Space, width: i32) -> i32 {
    if s.total == 0 {
        return 0;
    }
    let used = s.total.saturating_sub(s.free) as u128;
    (used * width.max(0) as u128 / s.total as u128) as i32
}

/// The bar turns red below 10 % free (10 % exactly is not below).
pub(crate) fn is_low(s: Space) -> bool {
    s.total > 0 && (s.free as u128) * 10 < s.total as u128
}

/// Warning below 20% free; critical below 10%. No invented warning for unknown capacity.
pub(crate) fn capacity_level(s: Space) -> theme::CapacityLevel {
    if is_low(s) {
        theme::CapacityLevel::Critical
    } else if s.total > 0 && (s.free as u128) * 5 < s.total as u128 {
        theme::CapacityLevel::Warning
    } else {
        theme::CapacityLevel::Normal
    }
}

/// "{free} free of {total}", both formatted as the shell does in Details.
pub(crate) fn space_line(s: Space) -> String {
    trf(
        "status.space_free",
        &[("free", &byte_size(s.free)), ("total", &byte_size(s.total))],
    )
}

fn byte_size(bytes: u64) -> String {
    let mut buf = [0u16; 32];
    if unsafe {
        StrFormatByteSizeEx(
            bytes,
            SFBS_FLAGS_TRUNCATE_UNDISPLAYED_DECIMAL_DIGITS,
            &mut buf,
        )
    }
    .is_err()
    {
        return crate::statusbar::format_size(bytes);
    }
    String::from_utf16_lossy(&buf[..buf.iter().position(|&c| c == 0).unwrap_or(buf.len())])
}

/// What the window knows of the drives' space: the newest read's numbers by drive root.
#[derive(Default)]
pub(crate) struct Spaces {
    read: u64,
    by_root: HashMap<String, Space>,
}

pub(crate) const WM_PC_SPACE: u32 = WM_APP + 15;
pub(crate) static SPACE: Mailbox<SpaceRead> = Mailbox::new();

pub(crate) struct SpaceRead {
    read: u64,
    root: String,
    space: Option<Space>,
}

fn disk_space(root: &str) -> Option<Space> {
    let (mut total, mut free) = (0u64, 0u64);
    let root = HSTRING::from(root);
    unsafe {
        GetDiskFreeSpaceExW(
            PCWSTR(root.as_ptr()),
            None,
            Some(&mut total),
            Some(&mut free),
        )
    }
    .ok()?;
    (total > 0).then_some(Space { total, free })
}

/// Reads the total and free bytes of the drives in `items` (This PC's rows) on workers: the local drives on one,
/// each network drive on its own, since one that does not answer blocks its thread for up to half a minute. Results
/// of an older read are dropped when they arrive.
pub(crate) unsafe fn read_space(app: *mut App, items: &[ShellItem]) {
    let sp = &mut (*app).space;
    sp.read += 1;
    let (read, hwnd) = (sp.read, (*app).hwnd.0 as isize);
    let (remote, local): (Vec<String>, Vec<String>) = items
        .iter()
        .filter_map(|i| drive_root(&i.parsing_name()))
        .partition(|r| drive_type(r) == DRIVE_REMOTE);
    let spawn = |roots: Vec<String>| {
        if !roots.is_empty() {
            std::thread::spawn(move || {
                crate::ui::background_priority();
                for root in roots {
                    let space = disk_space(&root);
                    let _ = SPACE.post(hwnd, WM_PC_SPACE, SpaceRead { read, root, space });
                }
            });
        }
    };
    spawn(local);
    remote.into_iter().for_each(|r| spawn(vec![r]));
}

/// WM_PC_SPACE: a drive's numbers arrived. A drive that stopped answering loses its bar.
pub(crate) unsafe fn on_space(app: *mut App, r: SpaceRead) {
    let sp = &mut (*app).space;
    if r.read != sp.read {
        return;
    }
    match r.space {
        Some(s) => sp.by_root.insert(r.root, s),
        None => sp.by_root.remove(&r.root),
    };
    let _ = InvalidateRect(Some((*app).list), None, false);
}

/// The space of row `i` when the active listing is This PC in Tiles and the row is a drive that answered.
unsafe fn row_space(app: *mut App, p: &crate::dual::PaneRef, i: usize) -> Option<Space> {
    drive_row(app, p, i).and_then(|root| (*app).space.by_root.get(&root).copied())
}

/// The root of row `i` when it is a drive of This PC shown in Tiles (the only view with the bar).
unsafe fn drive_row(app: *mut App, p: &crate::dual::PaneRef, i: usize) -> Option<String> {
    if p.views.view != View::Tiles {
        return None;
    }
    let l = nav::listing_of(app, p.tab).filter(|l| is_this_pc(&l.folder.parsing_name))?;
    drive_root(&l.items.get(i)?.parsing_name())
}

/// Text of a drive's tile line: the first is the total size, for a screen reader (the bar is painted in its place), the
/// second says the free space. A drive that has not answered (or has no media) shows no lines, and the shell is not
/// asked: its numbers may block.
pub(crate) unsafe fn tile_text(
    app: *mut App,
    p: &crate::dual::PaneRef,
    i: usize,
    sub: usize,
) -> Option<String> {
    let root = drive_row(app, p, i)?;
    let lines = crate::views::tile_columns(View::Tiles, nav::source_of(app, p.tab)?.column_count());
    let at = lines.iter().position(|&c| c as usize == sub)?;
    let space = (*app).space.by_root.get(&root).copied();
    Some(match (at, space) {
        (0, Some(s)) => byte_size(s.total),
        (1, Some(s)) => space_line(s),
        _ => String::new(),
    })
}

/// Whether column `sub` of row `i` is the line the bar is painted in: its text is not drawn.
pub(crate) unsafe fn is_bar_line(
    app: *mut App,
    p: &crate::dual::PaneRef,
    i: usize,
    sub: usize,
) -> bool {
    has_bar(app, p, i)
        && nav::source_of(app, p.tab).is_some_and(|s| {
            crate::views::tile_columns(View::Tiles, s.column_count()).first() == Some(&(sub as u32))
        })
}

/// Whether row `i` gets a bar (the list asks for its post-paint stage).
pub(crate) unsafe fn has_bar(app: *mut App, p: &crate::dual::PaneRef, i: usize) -> bool {
    row_space(app, p, i).is_some()
}

/// A flat storage gauge in the tile's middle label line. Used fill never
/// exceeds the measured ratio; in contrast themes retain an outlined track.
pub(crate) unsafe fn draw_bar(app: *mut App, p: &crate::dual::PaneRef, cd: &NMLVCUSTOMDRAW) {
    let i = cd.nmcd.dwItemSpec;
    let list = p.list;
    let mut label = RECT {
        left: LVIR_LABEL as i32,
        ..Default::default()
    };
    if SendMessageW(
        list,
        LVM_GETITEMRECT,
        Some(WPARAM(i)),
        Some(LPARAM(&mut label as *mut _ as isize)),
    )
    .0 == 0
    {
        return;
    }
    let dpi = GetDpiForWindow(list) as i32;
    let px = |dip: i32| ((dip * dpi + 48) / 96).max(1);
    let line = (label.bottom - label.top) / 3;
    let line = RECT {
        top: label.top + line,
        bottom: label.top + 2 * line,
        right: label.right - px(4),
        ..label
    };
    let selected = SendMessageW(
        list,
        windows::Win32::UI::Controls::LVM_GETITEMSTATE,
        Some(WPARAM(i)),
        Some(LPARAM(
            windows::Win32::UI::Controls::LVIS_SELECTED.0 as isize,
        )),
    )
    .0 != 0;
    draw_bar_in_line(app, p, i, cd.nmcd.hdc, line, selected);
}

/// Paint the existing capacity model inside its resolved label line.
/// Native fallback and Filebox-owned tiles share the ratio/color rules.
pub(crate) unsafe fn draw_bar_in_line(
    app: *mut App,
    p: &crate::dual::PaneRef,
    i: usize,
    dc: windows::Win32::Graphics::Gdi::HDC,
    line: RECT,
    selected: bool,
) {
    use windows::Win32::Graphics::Gdi::{CreateSolidBrush, DeleteObject, FillRect};
    let Some(s) = row_space(app, p, i).filter(|s| s.total > 0) else {
        return;
    };
    let t = &(*app).theme;
    let dpi = GetDpiForWindow(p.list) as i32;
    let px = |dip: i32| ((dip * dpi + 48) / 96).max(1);
    let line_height = line.bottom - line.top;
    let h = px(7).min(line_height.saturating_sub(2));
    if h <= 0 || line.right <= line.left {
        return;
    }
    let top = line.top + (line_height - h) / 2;
    let track = RECT {
        top,
        bottom: top + h,
        ..line
    };
    let solid = |r: &RECT, color: u32| {
        if r.right <= r.left || r.bottom <= r.top {
            return;
        }
        let b = CreateSolidBrush(COLORREF(color));
        FillRect(dc, r, b);
        let _ = DeleteObject(b.into());
    };
    let (area, ink) = if t.contrast.is_some() {
        let ink = if selected {
            theme::on_selection(t, t.text)
        } else {
            t.text
        };
        // Preserve the outline but measure the used proportion inside it.
        let border = px(1);
        theme::outline_round(
            dc,
            &RECT {
                right: track.right - 1,
                bottom: track.bottom - 1,
                ..track
            },
            ink,
            0,
            border,
        );
        (
            RECT {
                left: track.left + border,
                top: track.top + border,
                right: track.right - border,
                bottom: track.bottom - border,
            },
            ink,
        )
    } else {
        solid(&track, theme::capacity_track(t));
        (track, theme::capacity_ink(t, capacity_level(s)))
    };
    let used = used_width(s, area.right - area.left);
    if used > 0 {
        solid(
            &RECT {
                right: area.left + used,
                ..area
            },
            ink,
        );
    }
}

// ---- the network collector ---------------------------------------------------------------------

/// A new device was found, or the run ended.
pub(crate) const WM_DEVICES: u32 = WM_APP + 16;
const RESCAN_AFTER: Duration = Duration::from_secs(60);

#[derive(Default)]
struct Collector {
    /// What the runs found, by parsing name: kept for the process, so Network shows it at once.
    found: Vec<(String, Pidl)>,
    /// What the run in progress has met so far.
    seen: HashSet<String>,
    running: bool,
    ended: Option<Instant>,
    /// F5 was pressed: the next Network load starts a run.
    forced: bool,
}

static COLLECTOR: Mutex<Option<Collector>> = Mutex::new(None);

fn with<R>(f: impl FnOnce(&mut Collector) -> R) -> R {
    // A panic in a run leaves the state usable.
    let mut g = COLLECTOR.lock().unwrap_or_else(|e| e.into_inner());
    f(g.get_or_insert_with(Collector::default))
}

/// Whether a run may start: never while one runs, else when asked (F5) or when none ended in the last 60 s.
pub(crate) fn may_start(running: bool, ended: Option<Instant>, now: Instant, forced: bool) -> bool {
    !running && (forced || ended.is_none_or(|e| now.duration_since(e) > RESCAN_AFTER))
}

/// F5 on Network: the reload starts the collector again.
pub(crate) unsafe fn refresh_pressed(app: *mut App) {
    if nav::listing(app).is_some_and(|l| is_network(&l.folder.parsing_name)) {
        with(|c| c.forced = true);
    }
}

/// A Network listing is on screen: starts a run when one is due. A reload (a device came, the folder changed) starts
/// one only after F5.
pub(crate) fn on_shown(hwnd: isize, reload: bool) {
    let go = with(|c| {
        let forced = std::mem::take(&mut c.forced);
        let go = (!reload || forced) && may_start(c.running, c.ended, Instant::now(), forced);
        if go {
            (c.running, c.seen) = (true, HashSet::new());
        }
        go
    });
    if go {
        std::thread::spawn(move || run(hwnd));
    }
}

/// Enumerates Network, handing every device over the moment the shell returns it: the way Explorer's navigation does,
/// and beside it the plain listing. Either can block for half a minute.
fn run(hwnd: isize) {
    crate::ui::background_priority();
    let _com = ComInit::mta();
    let plain = std::thread::spawn(move || {
        crate::ui::background_priority();
        let _com = ComInit::mta();
        if let Ok(items) = ShellFolder::parse(NETWORK).and_then(|f| f.enumerate()) {
            items.iter().for_each(|i| keep(hwnd, i));
        }
    });
    // An enumeration with nothing that ends within seconds is not the shell's usual half-minute wait (seen once right
    // after a burst of launches): look again, twice at most.
    for attempt in 0..3 {
        let (started, before) = (Instant::now(), with(|c| c.seen.len()));
        if let Ok(folder) = ShellFolder::parse(NETWORK) {
            let _ = folder.enumerate_navigation(|item| {
                keep(hwnd, &item);
                true
            });
        }
        if attempt == 2
            || with(|c| c.seen.len()) > before
            || started.elapsed() > Duration::from_secs(10)
        {
            break;
        }
        std::thread::sleep(Duration::from_secs(1));
    }
    let _ = plain.join();
    // Devices this run did not meet are gone.
    with(|c| {
        let seen = std::mem::take(&mut c.seen);
        c.found.retain(|(n, _)| seen.contains(n));
        (c.running, c.ended) = (false, Some(Instant::now()));
    });
    post(hwnd);
}

/// Records a device the run in progress met, and tells the window when it is a new one.
fn keep(hwnd: isize, item: &ShellItem) {
    let name = item.parsing_name().to_lowercase();
    let new = with(|c| {
        c.seen.insert(name.clone());
        let new = !c.found.iter().any(|(n, _)| *n == name);
        if new {
            c.found.push((name, item.pidl.clone()));
        }
        new
    });
    if new {
        post(hwnd);
    }
}

fn post(hwnd: isize) {
    let _ = unsafe { PostMessageW(Some(HWND(hwnd as *mut _)), WM_DEVICES, WPARAM(0), LPARAM(0)) };
}

/// Whether a run is going.
pub(crate) fn searching() -> bool {
    with(|c| c.running)
}

/// What the collector found so far, as Network's items: each device once, by parsing name.
pub(crate) fn devices(folder: &ShellFolder) -> Vec<ShellItem> {
    with(|c| {
        c.found
            .iter()
            .map(|(_, pidl)| ShellItem {
                parent: folder.folder.clone(),
                pidl: pidl.clone(),
            })
            .collect()
    })
}

/// WM_DEVICES: a new device, or the end of a run (devices may be gone), makes the open Network listings reload the way
/// a change notification does (one a second at most).
pub(crate) unsafe fn on_devices(app: *mut App) {
    let mut active = false;
    for (n, t) in (*app).tabs.iter_mut().enumerate() {
        if matches!(&t.source, Some(crate::source::Source::Shell(l)) if is_network(&l.folder.parsing_name))
        {
            t.dirty = true;
            active |= n == (*app).active;
        }
    }
    if active && !(*app).change_armed {
        crate::arm_change(app, 150);
    }
    crate::ui::update_status(app);
}

/// The status bar's words for the Network listing: while searching, beside the item count; with nothing, that none
/// were found.
pub(crate) fn status(left: &str, count: usize) -> String {
    if searching() {
        format!("{left}  \u{b7}  {}", tr("status.devices_searching"))
    } else if count == 0 {
        tr("status.devices_none").to_string()
    } else {
        left.to_string()
    }
}

#[cfg(test)]
#[path = "places_tests.rs"]
mod tests;

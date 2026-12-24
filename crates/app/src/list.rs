//! The ListView: virtual items, sorting, shell context menus, keys, rename and middle-click.

use std::cell::{Cell, RefCell};

use fm_core::dragdrop;
use fm_core::i18n::{tr, trf};
use fm_core::undo::{self, Op};
use windows::Win32::Foundation::{COLORREF, E_NOINTERFACE, E_NOTIMPL, POINTL, S_OK};
use windows::Win32::Graphics::Gdi::{
    ClientToScreen,
    CreateSolidBrush,
    DT_CENTER,
    DT_END_ELLIPSIS,
    DT_NOPREFIX,
    DT_RIGHT,
    DT_SINGLELINE,
    DT_VCENTER,
    DrawTextW,
    FillRect,
    ScreenToClient,
    SelectObject,
    SetBkMode,
    SetTextColor,
    TRANSPARENT,
};
use windows::Win32::System::Com::IDataObject;
use windows::Win32::System::Ole::IDropTarget;
use windows::core::{AgileReference, GUID, HRESULT, IUnknown, Interface};

use super::*;
use crate::nav::{self, cur, listing, open_in_background, sort_listing, source};
use crate::source::Source;
use crate::ui::Entry;

pub(crate) unsafe fn on_notify(app: *mut App, lparam: LPARAM) -> LRESULT {
    let hdr = &*(lparam.0 as *const NMHDR);
    // A native delayed rename may arrive in a different pane: reject it
    // before the focus gate can turn that notification into a user action.
    if hdr.hwndFrom != (*app).list {
        if hdr.code == LVN_BEGINLABELEDITW {
            return LRESULT(1);
        }
        if hdr.code == LVN_ENDLABELEDITW {
            if (*app).renaming.as_ref().is_some_and(|r| r.list == hdr.hwndFrom) {
                (*app).renaming = None;
            }
            return LRESULT(0);
        }
    }
    // Gate 2: anything but painting and cell text from the other list moves the focus there first; while it cannot (a
    // handler is pumping), the notification acts on nothing. Echoes of a state change (it lost the focus, a row's
    // state changed by code) are no user action there: they act on nothing and move no focus, or the focus leaving
    // that list would pull it straight back.
    // An empty list asks for its empty text as it paints (LVN_GETEMPTYMARKUP), then sends LVN_FIRST - 61 (not in the
    // headers; seen right after it, 2026-12-21): a second list painted before its listing lands took the focus at start.
    let passive = matches!(
        hdr.code,
        LVN_GETDISPINFOW | LVN_ODCACHEHINT | NM_CUSTOMDRAW | LVN_GETINFOTIPW | LVN_GETEMPTYMARKUP
    ) || hdr.code == LVN_FIRST.wrapping_sub(61);
    let echo = matches!(
        hdr.code,
        NM_KILLFOCUS
            | NM_SETFOCUS
            | LVN_ITEMCHANGED
            | LVN_ITEMCHANGING
            | LVN_ODSTATECHANGED
            | LVN_HOTTRACK
            | NM_HOVER
            | NM_RELEASEDCAPTURE
            | LVN_DELETEALLITEMS
    );
    if !passive && hdr.hwndFrom != (*app).list && (echo || !dual::focus_list(app, hdr.hwndFrom)) {
        return match hdr.code {
            LVN_BEGINLABELEDITW | NM_RCLICK => LRESULT(1),
            LVN_ODFINDITEMW => LRESULT(-1),
            _ => LRESULT(0),
        };
    }
    if hdr.hwndFrom == (*app).list
        && crate::column_browser::loading(app)
        && matches!(
            hdr.code,
            LVN_ITEMACTIVATE | LVN_BEGINDRAG | LVN_BEGINRDRAG | NM_RCLICK | LVN_KEYDOWN
        )
    {
        // Explicit generation-checked rename intents (e.g. New Folder)
        // are still handled by the existing BEGINLABELEDIT gate below.
        return LRESULT(0);
    }
    match hdr.code {
        LVN_GETDISPINFOW => {
            let di = &mut *(lparam.0 as *mut NMLVDISPINFOW);
            if let Some(mut p) = dual::pane_of(app, hdr.hwndFrom) {
                fill_dispinfo(app, &mut p, &mut di.item);
            }
        }
        LVN_GETINFOTIPW => {
            let tip = &mut *(lparam.0 as *mut NMLVGETINFOTIPW);
            TIP_ROW.store(tip.iItem, std::sync::atomic::Ordering::Relaxed);
            if let Some(mut p) = dual::pane_of(app, hdr.hwndFrom) {
                copy_text(
                    &info_tip(
                        app,
                        &mut p,
                        tip.iItem,
                        tip.dwFlags.0 & LVGIT_UNFOLDED.0 == 0,
                    ),
                    tip.pszText,
                    tip.cchTextMax,
                );
            }
        }
        LVN_COLUMNCLICK => {
            if !crate::column_browser::enabled(app) {
                let nm = &*(lparam.0 as *const NMLISTVIEW);
                on_column_click(app, nm.iSubItem as usize);
            }
        }
        LVN_ITEMACTIVATE => {
            let nm = &*(lparam.0 as *const NMITEMACTIVATE);
            if nm.iItem >= 0 {
                nav::activate_or_tab(app, nm.iItem as usize, nm.uKeyFlags & LVKF_CONTROL != 0);
            }
        }
        LVN_ITEMCHANGED | LVN_ODSTATECHANGED => {
            if USER_INPUT.get() {
                crate::column_browser::cancel_pending_menu(app);
            }
            // Only the user's own pick keeps the search: not a selection the program restores (tab switch, reload).
            if hdr.code == LVN_ITEMCHANGED
                && (*(lparam.0 as *const NMLISTVIEW)).uNewState & LVIS_SELECTED.0 != 0
                && USER_INPUT.get()
            {
                source::keep_shown_search(app);
            }
            unselect_folded(app);
            SetTimer(Some((*app).hwnd), TIMER_STATUS, 100, None);
            panes::schedule_preview(app);
            let selected_changed = if hdr.code == LVN_ITEMCHANGED {
                let n = &*(lparam.0 as *const NMLISTVIEW);
                (n.uNewState ^ n.uOldState) & LVIS_SELECTED.0 != 0
            } else {
                let n = &*(lparam.0 as *const NMLVODSTATECHANGE);
                (n.uNewState.0 ^ n.uOldState.0) & LVIS_SELECTED.0 != 0
            };
            if selected_changed {
                crate::column_browser::selection_changed(app);
            }
        }
        LVN_ODCACHEHINT => {
            let nm = &*(lparam.0 as *const NMLVCACHEHINT);
            if let Some(mut p) = dual::pane_of(app, hdr.hwndFrom) {
                views::on_cache_hint(app, &mut p, nm.iFrom, nm.iTo);
            }
        }
        LVN_BEGINDRAG | LVN_BEGINRDRAG => begin_drag(app),
        NM_CUSTOMDRAW => {
            let Some(mut p) = dual::pane_of(app, hdr.hwndFrom) else {
                return LRESULT(0);
            };
            return LRESULT(
                draw_item(app, &mut p, &mut *(lparam.0 as *mut NMLVCUSTOMDRAW)) as isize,
            );
        }
        NM_RCLICK => {
            let nm = &*(lparam.0 as *const NMITEMACTIVATE);
            show_menu(app, nm.iItem >= 0, None);
            return LRESULT(1);
        }
        LVN_KEYDOWN => {
            let nm = &*(lparam.0 as *const NMLVKEYDOWN);
            on_key(app, VIRTUAL_KEY(nm.wVKey));
        }
        // A delayed second click is not a rename command. The native
        // ListView may ask independently of LVM_EDITLABELW: deny it unless
        // one explicit intent authorizes this pane and item.
        LVN_BEGINLABELEDITW => {
            let i = (*(lparam.0 as *const NMLVDISPINFOW)).item.iItem;
            let Some(intent) = (*app).rename_intent.take() else {
                return LRESULT(1);
            };
            if i < 0 || !intent.allows(app, hdr.hwndFrom, i as usize) {
                return LRESULT(1);
            }
            let i = i as usize;
            let Some(identity) = source(app).and_then(|s| crate::context_menu::row(s, i)) else {
                return LRESULT(1);
            };
            if matches!(source(app), Some(Source::Sftp(_))) {
                message((*app).hwnd, tr("err.rename_identity"));
                return LRESULT(1);
            }
            let Some(item) = editable_item(app, i) else {
                return LRESULT(1);
            };
            let rows = if intent.many {
                selected_indices((*app).list)
            } else {
                Vec::new()
            };
            // Capture all selected row identities before resolving any shell
            // names. The old live listing must not be borrowed across COM.
            let candidates = if rows.len() > 1 && rows.contains(&i) {
                let Some(src) = source(app) else {
                    return LRESULT(1);
                };
                let Some(candidates) = rows
                    .iter()
                    .copied()
                    .filter(|&r| r != i)
                    .map(|r| Some((r, crate::context_menu::row(src, r)?)))
                    .collect::<Option<Vec<_>>>()
                else {
                    return LRESULT(1);
                };
                candidates
            } else {
                Vec::new()
            };
            let others = if candidates.is_empty() {
                Vec::new()
            } else {
                let Some(paths) = selected_paths(app, &rows) else {
                    message((*app).hwnd, tr("err.rename_identity"));
                    return LRESULT(1);
                };
                paths.into_iter().zip(&rows).filter(|&(_, &r)| r != i).map(|(p, _)| p).collect()
            };
            let other_rows = if others.is_empty() {
                Vec::new()
            } else {
                candidates
            };
            let name = item.parsing_name();
            if name.is_empty() {
                return LRESULT(1);
            }
            let ext = source::shown_ext(&item);
            let stem = source::rename_stem(&item);
            let Ok(proofs) = undo::RenameTarget::capture_many(
                std::iter::once(name.as_str()).chain(others.iter().map(String::as_str)),
            ) else {
                message((*app).hwnd, tr("err.rename_identity"));
                return LRESULT(1);
            };
            let mut proofs = proofs.into_iter();
            let Some(proof) = proofs.next() else {
                return LRESULT(1);
            };
            let others: Vec<_> = proofs.collect();
            // Reading Shell names may pump messages. Do not open a stale edit.
            if !intent.allows(app, hdr.hwndFrom, i)
                || source(app).and_then(|s| crate::context_menu::row(s, i)).as_ref()
                    != Some(&identity)
                || !other_rows.iter().all(|(r, id)| {
                    source(app).and_then(|src| crate::context_menu::row(src, *r)).as_ref()
                        == Some(id)
                })
            {
                return LRESULT(1);
            }
            (*app).renaming = Some(Renaming {
                list: hdr.hwndFrom,
                tab: intent.tab,
                identity,
                proof,
                others,
                other_rows,
                ext,
            });
            if let Some(n) = stem {
                select_stem_later((*app).list, n);
            }
            return LRESULT(0);
        }
        LVN_ENDLABELEDITW => {
            let di = &*(lparam.0 as *const NMLVDISPINFOW);
            on_end_edit(app, hdr.hwndFrom, &di.item);
        }
        LVN_ODFINDITEMW => {
            // Type-to-select: a virtual list holds no text, so it asks us. 0 would mean "item 0 matches".
            let nm = &*(lparam.0 as *const NMLVFINDITEMW);
            let Some(s) = source(app) else {
                return LRESULT(-1);
            };
            if !nm.lvfi.flags.contains(LVFI_STRING) || nm.lvfi.psz.is_null() {
                return LRESULT(-1);
            }
            let needle = nm.lvfi.psz.to_string().unwrap_or_default();
            let wrap = nm.lvfi.flags.contains(LVFI_WRAP);
            // A row inside a folded group is not there to land on.
            let found = find_prefix(s.len(), nm.iStart.max(0) as usize, wrap, &needle, |i| {
                if listing(app).is_some_and(|l| l.is_folded(i)) {
                    String::new()
                } else {
                    source::row_text(app, i, 0)
                }
            });
            return LRESULT(found.map_or(-1, |i| i as isize));
        }
        _ => {}
    }
    LRESULT(0)
}

/// The row the list last asked an info tip for (-1 none).
static TIP_ROW: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(-1);

/// The rows were replaced: comctl32 keeps the info tip it last asked for by row number and shows it again for that
/// row without asking, so with the pointer resting there the old item's tip came back (measured with the real pointer;
/// TTM_POP, TTM_UPDATE and resetting the tool's text do not reach that copy). LVM_SETINFOTIP replaces it with the tip
/// of the item at that row now; a row past the end has no item to show a tip for. Call once the new rows are in place.
/// `forget_tip` for pane `p`'s list.
pub(crate) unsafe fn forget_tip_in(app: *mut App, p: &mut dual::PaneRef) {
    let row = TIP_ROW.load(std::sync::atomic::Ordering::Relaxed);
    if row < 0 || row as isize >= SendMessageW(p.list, LVM_GETITEMCOUNT, None, None).0 {
        return;
    }
    let mut text: Vec<u16> = info_tip(app, p, row, false).encode_utf16().chain([0]).collect();
    let set = LVSETINFOTIP {
        cbSize: size_of::<LVSETINFOTIP>() as u32,
        pszText: PWSTR(text.as_mut_ptr()),
        iItem: row,
        iSubItem: 0,
        ..Default::default()
    };
    SendMessageW(
        p.list,
        LVM_SETINFOTIP,
        None,
        Some(LPARAM(&set as *const _ as isize)),
    );
}

/// Presentation-only policy: read the pane's existing O(1) composition.
/// No provider calls or directory scan; a mixed/filtered/unknown folder,
/// disabled thumbnails or horizontal view always shows file names.
unsafe fn gallery_names_hidden(app: *mut App, p: &dual::PaneRef) -> bool {
    if !(*app).profile.hide_gallery_names || (*app).theme.contrast.is_some() {
        return false;
    }
    let Some(Source::Shell(l)) = nav::source_of(app, p.tab) else {
        return false;
    };
    crate::auto_view::gallery_without_idle_names(
        (*app).profile.hide_gallery_names,
        !(*app).profile.never_thumbnails,
        p.views.view.is_grid(),
        !l.held.is_empty() || !l.filters.is_empty() || !l.hide.is_empty(),
        l.title_counts().map(|(folders, _)| folders),
        l.composition(),
    )
}

/// The tip text of a list row: its full name when the list shows it cut off, then Type, Size and Date modified (the
/// source's own columns, so the shell's titles), one per line. Read from the cells the row already has or the shell's
/// column text, never from the file; empty for a row that is gone.
unsafe fn info_tip(app: *mut App, p: &mut dual::PaneRef, row: i32, folded: bool) -> String {
    let Some(s) = nav::source_of(app, p.tab) else {
        return String::new();
    };
    let Ok(i) = usize::try_from(row) else {
        return String::new();
    };
    if i >= s.len() {
        return String::new();
    }
    let cols = s.columns();
    // Hidden gallery names remain discoverable through the ordinary native
    // info-tip path even when comctl32 considers the label unfolded.
    let include_name = folded || gallery_names_hidden(app, p);
    // Shell columns by their property (`tip_columns`); the archive and search columns by position.
    let positions = match &s {
        Source::Shell(l) => tip_columns(&l.folder)
            .map(|k| k.and_then(|k| l.columns.iter().position(|c| c.index == k))),
        _ => [Some(2), Some(3), Some(1)],
    };
    let positions: Vec<usize> = positions.into_iter().flatten().collect();
    let fields: Vec<(String, String)> = positions
        .into_iter()
        .filter_map(|k| cols.get(k).map(|c| (c.title.clone(), source::row_text_in(app, p, i, k))))
        .collect();
    let text = tip_text(
        include_name.then(|| source::row_text_in(app, p, i, 0)).as_deref(),
        &fields,
    );
    // A folder compare shown: what this row is against the other pane, with both sides' size and time.
    match crate::compare_view::tip(app, p, i) {
        Some(c) if text.is_empty() => c,
        Some(c) => format!("{text}\n{c}"),
        None => text,
    }
}

/// The shell columns of Type, Size and Date modified in `folder`, found by property key: a ZIP folder numbers its
/// columns otherwise than a file system folder (its 1 to 3 are Type, Compressed size and Password protected).
fn tip_columns(folder: &ShellFolder) -> [Option<u32>; 3] {
    const STORAGE: GUID = GUID::from_u128(0xB725F130_47EF_101A_A5F1_02608C9EEBAC);
    const SUMMARY: GUID = GUID::from_u128(0x28636AA6_953D_11D2_B5D6_00C04FD918D0);
    let keys: Vec<(u32, (GUID, u32))> = (0..128)
        .map_while(|c| folder.column_key(c).map(|k| (c, (k.fmtid, k.pid))))
        .collect();
    let find = |want: &[(GUID, u32)]| keys.iter().find(|(_, k)| want.contains(k)).map(|(c, _)| *c);
    // Type is (SUMMARY, 11) in a file system folder and System.ItemTypeText (STORAGE, 4) in a ZIP folder (measured).
    [
        find(&[(SUMMARY, 11), (STORAGE, 4)]),
        find(&[(STORAGE, 12)]),
        find(&[(STORAGE, 14)]),
    ]
}

/// The name (when given), then each field with a value as `Title: value` on its own line.
fn tip_text(name: Option<&str>, fields: &[(String, String)]) -> String {
    let lines = name
        .into_iter()
        .map(str::to_string)
        .chain(fields.iter().filter(|(_, v)| !v.is_empty()).map(|(t, v)| format!("{t}: {v}")));
    lines.collect::<Vec<_>>().join("\n")
}

/// Makes `list`'s label edit select only the first `n` UTF-16 units: the first select-all it gets (the list's own,
/// whenever it comes) becomes (0, n), and a posted select covers a select-all that already happened.
pub(crate) unsafe fn select_stem_later(list: HWND, n: usize) {
    let edit = HWND(SendMessageW(list, LVM_GETEDITCONTROL, None, None).0 as *mut c_void);
    let _ = SetWindowSubclass(edit, Some(stem_subclass), STEM_ID, n);
    let _ = PostMessageW(Some(edit), EM_SETSEL, WPARAM(0), LPARAM(n as isize));
}

const STEM_ID: usize = 0x57E;

/// One-shot: turns the first EM_SETSEL(0, -1) into (0, n), and goes away at that or at the first user input.
unsafe extern "system" fn stem_subclass(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    _id: usize,
    n: usize,
) -> LRESULT {
    let select_all =
        msg == EM_SETSEL && wparam.0 == 0 && (lparam.0 == -1 || lparam.0 as u32 == u32::MAX);
    if select_all || matches!(msg, WM_KEYDOWN | WM_CHAR | WM_LBUTTONDOWN) {
        let _ = windows::Win32::UI::Shell::RemoveWindowSubclass(hwnd, Some(stem_subclass), STEM_ID);
    }
    if select_all {
        return DefSubclassProc(hwnd, msg, wparam, LPARAM(n as isize));
    }
    DefSubclassProc(hwnd, msg, wparam, lparam)
}

pub(crate) fn find_prefix(
    n: usize,
    start: usize,
    wrap: bool,
    needle: &str,
    name: impl Fn(usize) -> String,
) -> Option<usize> {
    let start = start.min(n);
    let needle = needle.to_lowercase();
    (start..n)
        .chain(if wrap { 0..start } else { 0..0 })
        .find(|&i| name(i).to_lowercase().starts_with(&needle))
}

/// Type-ahead for panes that take WM_CHAR themselves: (the new typed buffer, the text to look for), the needle empty
/// for a control character or a space (ignored). A pause over a second restarts the buffer; the same letter repeated
/// looks for that one letter again, to cycle through the names starting with it.
pub(crate) fn type_ahead(buf: &str, last_ms: u32, now_ms: u32, ch: char) -> (String, String) {
    if ch.is_control() || ch == ' ' {
        return (buf.to_string(), String::new());
    }
    let mut typed = if now_ms.wrapping_sub(last_ms) > 1000 {
        String::new()
    } else {
        buf.to_string()
    };
    typed.push(ch);
    let needle = if typed.chars().all(|c| c == ch) {
        ch.to_string()
    } else {
        typed.clone()
    };
    (typed, needle)
}

/// Whether row `i` is a file on the clipboard's cut; free while nothing is cut.
/// Whether row `i` of tab `t` is a file on the clipboard's cut; free while nothing is cut.
unsafe fn is_cut(app: *mut App, t: usize, i: usize) -> bool {
    !(*app).cut.is_empty()
        && nav::listing_of(app, t)
            .and_then(|l| l.items.get(i))
            .is_some_and(|it| (*app).cut.contains(&it.parsing_name().to_lowercase()))
}

/// WM_CLIPBOARDUPDATE: re-reads which files a cut put on the clipboard and repaints when that changed.
pub(crate) unsafe fn refresh_cut(app: *mut App) {
    let cut: std::collections::HashSet<String> =
        dragdrop::clipboard_cut_paths().iter().map(|p| p.to_lowercase()).collect();
    if cut != (*app).cut {
        (*app).cut = cut;
        let _ = InvalidateRect(Some((*app).list), None, false);
    }
}

/// Both image IDs occupy exactly the same native state slot. The first is
/// transparent, the second is visible; both are nonzero state-image IDs.
fn file_state_mask(selected: bool) -> u32 {
    (if selected { 2 } else { 1 }) << 12
}

unsafe fn fill_dispinfo(app: *mut App, p: &mut dual::PaneRef, item: &mut LVITEMW) {
    let i = item.iItem as usize;
    if item.mask.contains(LVIF_STATE)
        && item.iSubItem == 0
        && item.stateMask.0 & LVIS_CUT.0 != 0
        && is_cut(app, p.tab, i)
    {
        item.state = LIST_VIEW_ITEM_STATE_FLAGS(item.state.0 | LVIS_CUT.0);
    }
    // State 1 is an invisible unchecked slot; state 2 is visible. Selection
    // is the sole authority, even during keyboard and programmatic changes.
    if item.mask.contains(LVIF_STATE)
        && item.iSubItem == 0
        && item.stateMask.0 & LVIS_STATEIMAGEMASK.0 != 0
        && ui::file_check_images(p.list).is_some()
    {
        let selected = SendMessageW(
            p.list,
            LVM_GETITEMSTATE,
            Some(WPARAM(i)),
            Some(LPARAM(LVIS_SELECTED.0 as isize)),
        )
        .0 != 0;
        item.state = LIST_VIEW_ITEM_STATE_FLAGS(
            (item.state.0 & !LVIS_STATEIMAGEMASK.0) | file_state_mask(selected),
        );
    }
    let icon_view = p.views.view.px() > 0;
    if item.mask.contains(LVIF_IMAGE) && item.iSubItem == 0 && icon_view {
        item.iImage = views::image(app, p, i);
    }
    let Some(s) = nav::source_of(app, p.tab) else {
        return;
    };
    if i >= s.len() {
        return;
    }
    if item.mask.contains(LVIF_COLUMNS) && item.iSubItem == 0 {
        put_tile_columns(item, &views::tile_columns(p.views.view, s.column_count()));
    }
    if item.mask.contains(LVIF_TEXT) {
        copy_text(
            &source::row_text_in(app, p, i, item.iSubItem as usize),
            item.pszText,
            item.cchTextMax,
        );
    }
    if item.mask.contains(LVIF_IMAGE) && item.iSubItem == 0 && !icon_view {
        let icon = source::small_icon(app, p, i);
        item.iImage = views::tall_icon(app, p, icon);
    }
}

/// Fills a tile's extra-line request: the header positions, and zero formats when asked for. The list hands over room
/// for 20 of each.
fn put_tile_columns(item: &mut LVITEMW, cols: &[u32]) {
    if item.puColumns.is_null() {
        item.cColumns = 0;
        return;
    }
    let n = cols.len().min(20);
    // SAFETY: puColumns (and piColFmt when LVIF_COLFMT is asked) point at the list's 20-slot arrays.
    unsafe {
        for (k, &c) in cols[..n].iter().enumerate() {
            *item.puColumns.add(k) = c;
            if item.mask.contains(LVIF_COLFMT) && !item.piColFmt.is_null() {
                *item.piColFmt.add(k) = LIST_VIEW_ITEM_COLUMN_FORMAT_FLAGS(0);
            }
        }
    }
    item.cColumns = n as u32;
}

unsafe fn on_column_click(app: *mut App, sub: usize) {
    if let Some(Source::Search(s)) = &cur(app).source {
        let desc = match s.sort {
            Some((c, d)) if c == sub => !d,
            _ => sub == 3,
        };
        return source::sort_search(app, sub, desc);
    }
    if let Some(Source::Sftp(v)) = &mut cur(app).source {
        let desc = if v.sort.0 == sub { !v.sort.1 } else { sub == 3 };
        v.sort(sub, desc);
        let _ = InvalidateRect(Some((*app).list), None, true);
        return set_sort_arrow(app);
    }
    let Some(Source::Shell(l)) = &cur(app).source else {
        return;
    };
    let Some(col) = l.columns.get(sub) else {
        return;
    };
    if !crate::own_cols::sortable(col.index) {
        let _ = MessageBeep(MB_OK);
        return;
    }
    let desc = if col.index == l.sort_col {
        !l.sort_desc
    } else {
        col.descending_first()
    };
    sort_by(app, col.index, desc);
}

/// Sorts the active shell listing by shell column `col` (the header click, the command bar's Sort menu).
pub(crate) unsafe fn sort_by(app: *mut App, col: u32, desc: bool) {
    if !crate::own_cols::sortable(col) {
        return;
    }
    // An edit may have changed the visible set, not merely the order.
    if listing(app).is_some_and(|l| nav::colors_stale(l, (*app).tags.color_revision())) {
        refilter(app, |l| {
            l.sort_col = col;
            l.sort_desc = desc;
        });
        nav::remember_folder(app);
        return;
    }
    let list = (*app).list;
    let Some(Source::Shell(l)) = &mut cur(app).source else {
        return;
    };
    // The list keeps selection and focus per row position: carry them over to the same items. The sort moves the
    // items but not their PIDLs, so a PIDL's address is the item's identity (exact, unlike a case-folded name).
    let carry = snapshot(list, l.items.len(), |i| {
        l.items.get(i).map(|it| it.pidl.as_ptr() as usize)
    });
    l.sort_col = col;
    l.sort_desc = desc;
    let colors = nav::color_snapshot(app, l);
    sort_listing(l, colors.as_ref());
    // Rows moved between groups: the list's groups follow before it is asked where any row is.
    set_groups(app, true);
    // Icon views keep images per row position: drop them, or thumbnails stay where their files were.
    views::reset(app, l.items.len());
    restore(
        list,
        &carry,
        l.items.iter().map(|it| it.pidl.as_ptr() as usize),
    );
    let _ = InvalidateRect(Some(list), None, true);
    set_sort_arrow(app);
    nav::remember_folder(app);
}

/// Selection and focus of a list by row identity, to carry across a re-sort.
pub(crate) struct Carry {
    all: bool,
    selected: std::collections::HashSet<usize>,
    focused: Option<usize>,
}

/// The list keeps selection and focus per row position: `key` names the item at a position, and `restore` puts the
/// state back on the same keys. `n` is the row count.
pub(crate) unsafe fn snapshot(list: HWND, n: usize, key: impl Fn(usize) -> Option<usize>) -> Carry {
    let focus = SendMessageW(
        list,
        LVM_GETNEXTITEM,
        Some(WPARAM(usize::MAX)),
        Some(LPARAM(LVNI_FOCUSED as isize)),
    )
    .0;
    // Ctrl+A then sort: every row stays selected whatever the order, so only the focus moves (collecting and
    // re-setting each row costs 0.15 s per 20k rows).
    let all = SendMessageW(list, LVM_GETSELECTEDCOUNT, None, None).0 as usize == n;
    let selected = if all {
        Default::default()
    } else {
        selected_indices(list).into_iter().filter_map(&key).collect()
    };
    Carry {
        all,
        selected,
        focused: usize::try_from(focus).ok().and_then(key),
    }
}

/// Puts the snapshot's state on the rows whose keys (in the new order) it names; the Shift+click anchor follows the
/// focused item, and that row stays in view.
pub(crate) unsafe fn restore(list: HWND, c: &Carry, keys: impl Iterator<Item = usize>) {
    let mask = if c.all {
        LVIS_FOCUSED.0
    } else {
        LVIS_SELECTED.0 | LVIS_FOCUSED.0
    };
    set_item_state(
        list,
        usize::MAX,
        LIST_VIEW_ITEM_STATE_FLAGS(0),
        LIST_VIEW_ITEM_STATE_FLAGS(mask),
    );
    let mut row = None;
    for (i, p) in keys.enumerate() {
        if !c.all && c.selected.contains(&p) {
            set_item_state(list, i, LVIS_SELECTED, LVIS_SELECTED);
        }
        if c.focused == Some(p) {
            set_item_state(list, i, LVIS_FOCUSED, LVIS_FOCUSED);
            row = Some(i);
        }
    }
    if let Some(i) = row {
        SendMessageW(list, LVM_SETSELECTIONMARK, None, Some(LPARAM(i as isize)));
        SendMessageW(list, LVM_ENSUREVISIBLE, Some(WPARAM(i)), Some(LPARAM(0)));
    }
}

/// Marks the sorted column's header item with the sort direction (draw_header paints the arrow).
pub(crate) unsafe fn set_sort_arrow(app: *mut App) {
    let header = HWND(SendMessageW((*app).list, LVM_GETHEADER, None, None).0 as *mut c_void);
    let sorted = match source(app) {
        Some(Source::Search(s)) => s.sort,
        Some(Source::Sftp(v)) => Some(v.sort),
        _ => listing(app).and_then(|l| {
            l.columns.iter().position(|c| c.index == l.sort_col).map(|p| (p, l.sort_desc))
        }),
    };
    let n = SendMessageW(header, HDM_GETITEMCOUNT, None, None).0.max(0) as usize;
    for i in 0..n {
        let mut hi = HDITEMW {
            mask: HDI_FORMAT,
            ..Default::default()
        };
        SendMessageW(
            header,
            HDM_GETITEMW,
            Some(WPARAM(i)),
            Some(LPARAM(&mut hi as *mut _ as isize)),
        );
        hi.fmt.0 &= !(HDF_SORTUP.0 | HDF_SORTDOWN.0);
        match sorted {
            Some((p, desc)) if p == i => {
                hi.fmt.0 |= if desc { HDF_SORTDOWN.0 } else { HDF_SORTUP.0 }
            }
            _ => {}
        }
        SendMessageW(
            header,
            HDM_SETITEMW,
            Some(WPARAM(i)),
            Some(LPARAM(&hi as *const _ as isize)),
        );
    }
}

/// The active listing's groups on the list (none when `on` is false or it has none). Off before any item-count
/// change and on after it: the list lays out its groups by their item counts.
pub(crate) unsafe fn set_groups(app: *mut App, on: bool) {
    let on = on && (*app).views.view != views::View::List && !crate::column_browser::enabled(app); // comctl32 has no groups in list mode
    let list = (*app).list;
    SendMessageW(list, LVM_REMOVEALLGROUPS, None, None);
    let shown = shown_groups(app).filter(|g| on && !g.0.is_empty());
    // The callback is set only while groups show: left set without them, comctl32 (CLVItemStore::OnGetItem) reads a
    // group that is not there once the item count changes. Without it the list refuses groups (-1).
    let Some((groups, rows)) = shown.filter(|_| {
        set_callback(app, true)
            && SendMessageW(list, LVM_ENABLEGROUPVIEW, Some(WPARAM(1)), None).0 >= 0
    }) else {
        SendMessageW(list, LVM_ENABLEGROUPVIEW, Some(WPARAM(0)), None);
        set_callback(app, false);
        return;
    };
    // Light group headers: no border band, secondary header text.
    {
        let t = &(*app).theme;
        let m = LVGROUPMETRICS {
            cbSize: size_of::<LVGROUPMETRICS>() as u32,
            mask: LVGMF_BORDERSIZE | LVGMF_TEXTCOLOR,
            Left: 0,
            Top: 0,
            Right: 0,
            Bottom: 0,
            crHeader: COLORREF(t.secondary_text),
            ..Default::default()
        };
        SendMessageW(
            list,
            LVM_SETGROUPMETRICS,
            None,
            Some(LPARAM(&m as *const _ as isize)),
        );
    }
    let tall = set_group_band(list);
    // Only a folder's groups fold (`set_folded`); a duplicate search's sets do not.
    let folds = listing(app).map(|l| &l.folded);
    for (id, (label, first)) in groups.iter().enumerate() {
        let end = groups.get(id + 1).map_or(rows, |g| g.1);
        let mut header: Vec<u16> =
            nav::group_header(label, *first, end).encode_utf16().chain([0]).collect();
        let fold = if folds.is_some_and(|f| f.contains(label)) {
            LVGS_COLLAPSED.0
        } else {
            0
        };
        let collapsible = if folds.is_some() {
            LVGS_COLLAPSIBLE.0
        } else {
            0
        };
        let g = LVGROUP {
            cbSize: size_of::<LVGROUP>() as u32,
            mask: LVGF_HEADER
                | LVGF_GROUPID
                | LVGF_ITEMS
                | LVGF_STATE
                | if tall { LVGF_TITLEIMAGE } else { LVGF_NONE },
            pszHeader: PWSTR(header.as_mut_ptr()),
            iTitleImage: 0,
            iGroupId: id as i32,
            cItems: (end - *first) as u32,
            state: LIST_VIEW_GROUP_STATE_FLAGS(collapsible | fold),
            stateMask: LIST_VIEW_GROUP_STATE_FLAGS(LVGS_COLLAPSIBLE.0 | LVGS_COLLAPSED.0),
            ..Default::default()
        };
        SendMessageW(
            list,
            LVM_INSERTGROUP,
            Some(WPARAM(usize::MAX)),
            Some(LPARAM(&g as *const _ as isize)),
        );
    }
}

/// The existing native title-image adapter requests the measured Filebox
/// heading band without changing LVGROUPMETRICS.Top (a selectable border).
/// The transparent 1px-wide image is a size carrier, never visible content.
unsafe fn group_band(list: HWND) -> HIMAGELIST {
    HIMAGELIST(
        SendMessageW(
            list,
            LVM_GETIMAGELIST,
            Some(WPARAM(LVSIL_GROUPHEADER as usize)),
            None,
        )
        .0,
    )
}

unsafe fn release_group_band(list: HWND) {
    if !group_band(list).is_invalid() {
        let old = HIMAGELIST(
            SendMessageW(
                list,
                LVM_SETIMAGELIST,
                Some(WPARAM(LVSIL_GROUPHEADER as usize)),
                Some(LPARAM(0)),
            )
            .0,
        );
        if !old.is_invalid() {
            let _ = ImageList_Destroy(Some(old));
        }
    }
}

unsafe fn set_group_band(list: HWND) -> bool {
    let dpi = GetDpiForWindow(list);
    let tdpi = theme::text_dpi(dpi);
    let height = crate::layout::GroupHeaderSpacing::new(dpi, tdpi).band_height(theme::line(dpi));
    let previous = group_band(list);
    let (mut width, mut old_height) = (0, 0);
    if !previous.is_invalid()
        && ImageList_GetIconSize(previous, Some(&mut width), Some(&mut old_height)).as_bool()
        && width == 1
        && old_height == height
        && ImageList_GetImageCount(previous) == 1
    {
        return true;
    }
    let band = ImageList_Create(1, height, ILC_COLOR32, 1, 1);
    if band.is_invalid() {
        release_group_band(list);
        return false;
    }
    // An actual transparent image makes title index 0 valid on every
    // comctl version. The shared-image-list owner releases it on teardown.
    let added = views::dib(1, height).is_some_and(|(bitmap, bits)| {
        *bits.add(3) = 1;
        let index = ImageList_Add(band, bitmap, None);
        let _ = DeleteObject(bitmap.into());
        index == 0
    });
    if !added {
        let _ = ImageList_Destroy(Some(band));
        release_group_band(list);
        return false;
    }
    let old = HIMAGELIST(
        SendMessageW(
            list,
            LVM_SETIMAGELIST,
            Some(WPARAM(LVSIL_GROUPHEADER as usize)),
            Some(LPARAM(band.0)),
        )
        .0,
    );
    if group_band(list) != band {
        let _ = ImageList_Destroy(Some(band));
        release_group_band(list);
        return false;
    }
    if !old.is_invalid() && old != band {
        let _ = ImageList_Destroy(Some(old));
    }
    true
}

/// After a Windows text size change: the shown groups' header band at the new size, without taking the groups off.
pub(crate) unsafe fn refresh_group_band(app: *mut App) {
    let list = (*app).list;
    // Off (list mode, or mid-reload): `set_groups` sizes the band when they come back.
    if SendMessageW(list, LVM_ISGROUPVIEWENABLED, None, None).0 == 0 {
        return;
    }
    let tall = set_group_band(list);
    for id in 0..shown_groups(app).map_or(0, |g| g.0.len()) {
        let g = LVGROUP {
            cbSize: size_of::<LVGROUP>() as u32,
            mask: LVGF_TITLEIMAGE,
            iTitleImage: if tall { 0 } else { -1 },
            ..Default::default()
        };
        SendMessageW(
            list,
            LVM_SETGROUPINFO,
            Some(WPARAM(id)),
            Some(LPARAM(&g as *const _ as isize)),
        );
    }
}

/// Sets (or clears) the virtual list's IOwnerDataCallback. Since Vista a virtual list ignores LVITEM.iGroupId and
/// asks that callback which rows each group holds; it goes in through the list's IListView (both undocumented).
unsafe fn set_callback(app: *mut App, on: bool) -> bool {
    const IID_ILISTVIEW: GUID = GUID::from_u128(0xE5B16AF2_3990_4681_A609_1F060CD14269); // Windows 7 and later
    let mut lv: *mut c_void = std::ptr::null_mut();
    SendMessageW(
        (*app).list,
        LVM_FIRST + 189,
        Some(WPARAM(&IID_ILISTVIEW as *const GUID as usize)),
        Some(LPARAM(&mut lv as *mut _ as isize)),
    );
    if lv.is_null() {
        return false;
    }
    let lv = IUnknown::from_raw(lv);
    // IListView::SetOwnerDataCallback: vtable slot 112 (IUnknown 3, IOleWindow 2, then 107 methods before it).
    let slot = (*(lv.as_raw() as *const *const *const c_void)).add(112).read();
    let set: unsafe extern "system" fn(*mut c_void, *mut c_void) -> HRESULT =
        std::mem::transmute(slot);
    let cb = if on {
        Box::into_raw(Box::new(Groups {
            vtbl: &GROUPS_VTBL,
            refs: Cell::new(1),
            app,
        }))
    } else {
        std::ptr::null_mut()
    };
    let ok = set(lv.as_raw(), cb.cast()).is_ok();
    // The list keeps its own reference (and releases it when the callback is replaced or cleared).
    if on {
        groups_release(cb);
    }
    ok
}

/// IOwnerDataCallback {44C09D56-8D3B-419D-A462-7B956B105B47}, answering from the active listing's groups (runs of
/// rows).
#[repr(C)]
struct Groups {
    vtbl: &'static GroupsVtbl,
    refs: Cell<u32>,
    app: *mut App,
}

#[repr(C)]
struct GroupsVtbl {
    query_interface:
        unsafe extern "system" fn(*mut Groups, *const GUID, *mut *mut c_void) -> HRESULT,
    add_ref: unsafe extern "system" fn(*mut Groups) -> u32,
    release: unsafe extern "system" fn(*mut Groups) -> u32,
    get_item_position: unsafe extern "system" fn(*mut Groups, i32, *mut POINT) -> HRESULT,
    set_item_position: unsafe extern "system" fn(*mut Groups, i32, POINT) -> HRESULT,
    get_item_in_group: unsafe extern "system" fn(*mut Groups, i32, i32, *mut i32) -> HRESULT,
    get_item_group: unsafe extern "system" fn(*mut Groups, i32, i32, *mut i32) -> HRESULT,
    get_item_group_count: unsafe extern "system" fn(*mut Groups, i32, *mut i32) -> HRESULT,
    on_cache_hint: unsafe extern "system" fn(*mut Groups, LVITEMINDEX, LVITEMINDEX) -> HRESULT,
}

static GROUPS_VTBL: GroupsVtbl = GroupsVtbl {
    query_interface: groups_query,
    add_ref: groups_add_ref,
    release: groups_release,
    get_item_position: groups_position,
    set_item_position: groups_set_position,
    get_item_in_group: groups_item_in_group,
    get_item_group: groups_item_group,
    get_item_group_count: groups_item_group_count,
    on_cache_hint: groups_cache_hint,
};

unsafe extern "system" fn groups_query(
    this: *mut Groups,
    iid: *const GUID,
    out: *mut *mut c_void,
) -> HRESULT {
    let ok =
        *iid == IUnknown::IID || *iid == GUID::from_u128(0x44C09D56_8D3B_419D_A462_7B956B105B47);
    *out = if ok {
        this.cast()
    } else {
        std::ptr::null_mut()
    };
    if !ok {
        return E_NOINTERFACE;
    }
    groups_add_ref(this);
    S_OK
}

unsafe extern "system" fn groups_add_ref(this: *mut Groups) -> u32 {
    (*this).refs.set((*this).refs.get() + 1);
    (*this).refs.get()
}

unsafe extern "system" fn groups_release(this: *mut Groups) -> u32 {
    let n = (*this).refs.get() - 1;
    (*this).refs.set(n);
    if n == 0 {
        drop(Box::from_raw(this));
    }
    n
}

unsafe extern "system" fn groups_position(_: *mut Groups, _: i32, _: *mut POINT) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "system" fn groups_set_position(_: *mut Groups, _: i32, _: POINT) -> HRESULT {
    E_NOTIMPL
}

/// The row of item `n` of group `g`.
unsafe extern "system" fn groups_item_in_group(
    this: *mut Groups,
    g: i32,
    n: i32,
    row: *mut i32,
) -> HRESULT {
    *row = group_runs((*this).app).get(g as usize).map_or(0, |r| r.1 as i32) + n;
    S_OK
}

/// The group of `row` (each row is in one group).
unsafe extern "system" fn groups_item_group(
    this: *mut Groups,
    row: i32,
    _occurrence: i32,
    g: *mut i32,
) -> HRESULT {
    *g = group_runs((*this).app).partition_point(|r| r.1 as i32 <= row).saturating_sub(1) as i32;
    S_OK
}

unsafe extern "system" fn groups_item_group_count(_: *mut Groups, _: i32, n: *mut i32) -> HRESULT {
    *n = 1;
    S_OK
}

unsafe extern "system" fn groups_cache_hint(
    _: *mut Groups,
    _: LVITEMINDEX,
    _: LVITEMINDEX,
) -> HRESULT {
    S_OK
}

/// The active listing's groups; none while the tab shows anything else (the list may ask before set_groups runs).
unsafe fn group_runs<'a>(app: *mut App) -> &'a [(String, usize)] {
    shown_groups(app).map_or(&[], |g| g.0)
}

/// The active tab's groups (label, first row) and its row count: a folder's, or the sets of a duplicate search.
unsafe fn shown_groups<'a>(app: *mut App) -> Option<(&'a [(String, usize)], usize)> {
    shown_groups_of(app, (*app).active)
}

/// `shown_groups` of tab `t`.
unsafe fn shown_groups_of<'a>(app: *mut App, t: usize) -> Option<(&'a [(String, usize)], usize)> {
    if t == (*app).active && crate::column_browser::enabled(app) {
        return None;
    }
    match nav::source_of(app, t)? {
        Source::Shell(l) => Some((&l.groups, l.items.len())),
        Source::Search(s) => s.dups.as_ref().map(|d| (&d.groups[..], s.rows.len())),
        _ => None,
    }
}

/// Drags the selection with the shell's data object; the shell performs the operation and the change watch refreshes.
pub(crate) unsafe fn begin_drag(app: *mut App) {
    let sel = selected_indices((*app).list);
    let data = match source(app) {
        Some(Source::Shell(l)) => {
            let items: Vec<&ShellItem> = sel.iter().filter_map(|&i| l.items.get(i)).collect();
            if items.is_empty() {
                return;
            }
            dragdrop::data_object(&l.folder, &items, (*app).hwnd)
        }
        // Rows come from many folders: by parsing name, through a shell item array.
        Some(Source::Search(s)) => {
            let paths: Vec<String> = sel
                .iter()
                .filter_map(|&i| s.rows.get(i))
                .map(|r| r.item.parsing_name())
                .collect();
            if paths.is_empty() {
                return;
            }
            dragdrop::data_object_of_paths(&paths)
        }
        // RAR members are extracted first (a password is asked for if needed) and offered as copies of those files.
        Some(Source::Archive(a)) => {
            let picked: Vec<fm_core::archive::Entry> =
                sel.iter().filter_map(|&i| a.rows.get(i)).cloned().collect();
            if picked.is_empty() {
                return;
            }
            let archive = a.listing.archive.clone();
            let extracted = source::with_password(app, &archive, || match source(app) {
                Some(Source::Archive(a)) => a.listing.extract_for_drag(&picked),
                _ => Err(windows::core::Error::from(windows::Win32::Foundation::E_ABORT).into()),
            });
            let paths = match extracted {
                Some(Ok(p)) => p,
                None => return,
                Some(Err(e)) => {
                    message((*app).hwnd, &trf("err.drag", &[("error", &e)]));
                    return;
                }
            };
            let strings: Vec<String> = paths.iter().map(|p| p.display().to_string()).collect();
            match dragdrop::data_object_of_paths(&strings) {
                Ok(d) => {
                    crate::watchdog::modal(); // the drag runs its own loop until the drop
                    if let Err(e) = dragdrop::drag_with(
                        &d,
                        ui::view_hwnd(app),
                        windows::Win32::System::Ole::DROPEFFECT_COPY,
                    ) {
                        message((*app).hwnd, &trf("err.drag", &[("error", &e)]));
                    }
                }
                Err(e) => message((*app).hwnd, &trf("err.drag", &[("error", &e)])),
            }
            return;
        }
        _ => return,
    };
    let d = match data {
        Ok(d) => d,
        Err(e) => {
            fm_core::crash::log(&format!("drag data object failed: {e}"));
            message((*app).hwnd, &trf("err.drag", &[("error", &e)]));
            return;
        }
    };
    use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON, VK_RBUTTON};
    // Physical buttons: a button already up when the loop starts makes it drop at once where the pointer is.
    let button_down =
        GetAsyncKeyState(VK_LBUTTON.0 as i32) < 0 || GetAsyncKeyState(VK_RBUTTON.0 as i32) < 0;
    let start = std::time::Instant::now();
    let r = {
        // Home answers the shell's request for the drag image only inside this call.
        let _grant = crate::home::grant_drag_image(ui::view_hwnd(app));
        crate::watchdog::modal(); // the drag runs its own loop until the drop
        dragdrop::drag(&d, ui::view_hwnd(app))
    };
    // Every drag that moved nothing is logged, so the next live run can say why a target never got it.
    if let Some(note) = dragdrop::drag_note(
        &r,
        dragdrop::performed_effect(&d),
        button_down,
        start.elapsed().as_millis(),
    ) {
        fm_core::crash::log(&note);
    }
    // A refused or cancelled drop is a success code (Ok, effect NONE) and shows nothing, as in Explorer.
    if let Err(e) = r {
        message((*app).hwnd, &trf("err.drag", &[("error", &e)]));
    }
}

/// The list row under the screen point, or -1.
unsafe fn row_at(list: HWND, pt: POINTL) -> isize {
    let mut p = POINT { x: pt.x, y: pt.y };
    let _ = ScreenToClient(list, &mut p);
    let mut ht = LVHITTESTINFO {
        pt: p,
        ..Default::default()
    };
    SendMessageW(
        list,
        LVM_HITTEST,
        None,
        Some(LPARAM(&mut ht as *mut _ as isize)),
    )
    .0
}

/// A paste or drop of `sources` into `dest`, read before the shell runs it (see `undo::plan_transfer`).
pub(crate) fn plan_transfer(sources: &[String], dest: &str) -> Vec<undo::Sent> {
    if !ui::is_fs_path(dest) {
        return Vec::new();
    }
    let temp = std::env::temp_dir().to_string_lossy().to_lowercase();
    let sources: Vec<String> = sources
        .iter()
        .filter(|s| !extracted_for_transfer(&s.to_lowercase(), &temp))
        .cloned()
        .collect();
    undo::plan_transfer(&sources, dest)
}

/// Files an archive was extracted to for a transfer (the zip folder's `%TEMP%\Temp1_x.zip`, our own archive
/// folders): once cleaned up, undo would take the copy for a move and put it back there. Other files under %TEMP%
/// are ordinary files. Both arguments lowercase.
fn extracted_for_transfer(path: &str, temp: &str) -> bool {
    let Some(rest) = path
        .strip_prefix(temp.trim_end_matches('\\'))
        .and_then(|r| r.strip_prefix('\\'))
    else {
        return false;
    };
    let top = rest.split('\\').next().unwrap_or("");
    let zip = top
        .strip_prefix("temp")
        .and_then(|t| t.split_once('_'))
        .is_some_and(|(n, _)| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()));
    zip || top.starts_with("filebox-archive")
        || top.starts_with("filebox-show-")
        || top.starts_with("filebox-sftp-")
}

/// Marks folder row `row` (None: none) as where a drag would drop; the rows that change are drawn again.
pub(crate) unsafe fn set_drop_row(app: *mut App, row: Option<usize>) {
    set_drop_row_of(app, (*app).list, row);
}

/// `set_drop_row` for the pane of `list`.
unsafe fn set_drop_row_of(app: *mut App, list: HWND, row: Option<usize>) {
    let Some(p) = dual::pane_of(app, list) else {
        return;
    };
    let old = std::mem::replace(&mut p.view.drop_row, row);
    for i in [old, row].into_iter().flatten().filter(|_| old != row) {
        SendMessageW(
            list,
            LVM_REDRAWITEMS,
            Some(WPARAM(i)),
            Some(LPARAM(i as isize)),
        );
    }
}

thread_local! {
    /// Each list's own drop target and the data the smoke hook drags with (`drop_hook`), by list.
    #[allow(clippy::type_complexity)] // one slot per list, named once here
    static LIST_DROP: RefCell<Vec<(HWND, Option<IDropTarget>, Option<IDataObject>)>> = const { RefCell::new(Vec::new()) };
}

/// Revoked drag targets may still be held by COM or a nested drag loop.
/// The App allocation belongs to the UI STA, not to those objects.
#[derive(Clone, Copy)]
pub(crate) struct DropOwner {
    ptr: usize,
    thread: u32,
}
impl DropOwner {
    pub(crate) fn new(app: *mut App) -> Self {
        Self {
            ptr: app as usize,
            thread: unsafe { windows::Win32::System::Threading::GetCurrentThreadId() },
        }
    }

    fn allowed(self, thread: u32, closing: bool) -> bool {
        !closing && self.thread == thread
    }

    pub(crate) fn app(self) -> Option<*mut App> {
        self.allowed(
            unsafe { windows::Win32::System::Threading::GetCurrentThreadId() },
            crate::jobs::closing(),
        )
        .then_some(self.ptr as *mut App)
    }
}

/// Release the extra COM references held for smoke hooks on the UI STA,
/// after HWND teardown has revoked the registered targets.
pub(crate) fn release_drop_targets() {
    let targets = LIST_DROP.with_borrow_mut(std::mem::take);
    drop(targets);
}

/// The smoke checks' hook on the drop mark, window messages only: WM_APP+0x63 drags the listing's first file over the
/// list to the screen point `lparam` (x | y << 16) as a drag from outside would (wparam 0), leaves (1), or answers the
/// marked row + 1, 0 for none (2). Any program of the user can send it, release builds too: it only hovers, as a drag
/// held over the list does (marks a row); it never drops, so nothing is copied or moved.
unsafe fn drop_hook(app: *mut App, list: HWND, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    use windows::Win32::System::Ole::{DROPEFFECT_COPY, DROPEFFECT_LINK, DROPEFFECT_MOVE};
    use windows::Win32::System::SystemServices::{MK_LBUTTON, MODIFIERKEYS_FLAGS};
    let slot = |d: &Vec<(HWND, Option<IDropTarget>, Option<IDataObject>)>| {
        d.iter().find(|s| s.0 == list).map(|s| (s.1.clone(), s.2.clone()))
    };
    let set_data = |data: Option<IDataObject>| {
        LIST_DROP.with_borrow_mut(|d| {
            d.iter_mut().filter(|s| s.0 == list).for_each(|s| s.2 = data.clone())
        })
    };
    let Some((target, data)) = LIST_DROP.with_borrow(slot) else {
        return LRESULT(-1);
    };
    let Some(target) = target else {
        return LRESULT(-1);
    };
    let Some(tab) = dual::pane_of(app, list).map(|p| p.tab) else {
        return LRESULT(-1);
    };
    let pt = POINTL {
        x: lparam.0 as i16 as i32,
        y: (lparam.0 >> 16) as i16 as i32,
    };
    let keys = MODIFIERKEYS_FLAGS(MK_LBUTTON.0);
    let mut effect = DROPEFFECT_COPY | DROPEFFECT_MOVE | DROPEFFECT_LINK;
    match wparam.0 {
        0 => match data {
            Some(_) => {
                LRESULT(target.DragOver(keys, pt, &mut effect).map_or(-1, |_| effect.0 as isize))
            }
            None => {
                let Some(l) = nav::listing_of(app, tab) else {
                    return LRESULT(-1);
                };
                let Some(file) = l.items.iter().find(|i| !i.is_folder()) else {
                    return LRESULT(-1);
                };
                let Ok(d) = dragdrop::data_object(&l.folder, &[file], (*app).hwnd) else {
                    return LRESULT(-1);
                };
                set_data(Some(d.clone()));
                LRESULT(
                    target.DragEnter(&d, keys, pt, &mut effect).map_or(-1, |_| effect.0 as isize),
                )
            }
        },
        1 => {
            set_data(None);
            let _ = target.DragLeave();
            LRESULT(0)
        }
        _ => LRESULT(
            dual::pane_of(app, list)
                .and_then(|p| p.view.drop_row)
                .map_or(0, |r| r as isize + 1),
        ),
    }
}

/// Drops land on the folder item under the cursor, else on the folder `list`'s pane shows: each closure finds its pane
/// by its list at drag time (a drag from the other pane keeps the focus there).
pub(crate) unsafe fn register_drop(app: *mut App, list: HWND) {
    let owner = DropOwner::new(app);
    // The callbacks must be Send + Sync (0.101's implement objects): the handle travels as an integer,
    // the cached target as an agile reference, shared state behind Arc<Mutex<..>>.
    let lh = list.0 as isize;
    let tab_of =
        move |app: *mut App| unsafe { dual::pane_of(app, HWND(lh as *mut c_void)).map(|p| p.tab) };
    // The forwarder re-enters a target only when pick returns a different object, so reuse it per (listing, item).
    #[allow(clippy::type_complexity)] // a local drop-target cache, named once here
    let last: std::sync::Arc<
        std::sync::Mutex<Option<((String, Option<String>), AgileReference<IDropTarget>)>>,
    > = Default::default();
    let cache = last.clone();
    let pick = move |pt: POINTL| -> Option<IDropTarget> {
        let app = owner.app()?;
        unsafe {
            let hwnd = (*app).hwnd;
            if HWND(lh as *mut c_void) == (*app).list && crate::column_browser::loading(app) {
                return None;
            }
            let l = nav::listing_of(app, tab_of(app)?)?;
            let i = row_at(HWND(lh as *mut c_void), pt);
            let folder_item =
                usize::try_from(i).ok().and_then(|i| l.items.get(i)).filter(|it| it.is_folder());
            // By parsing names, the item's too: a PIDL's address can be reused by a later folder's allocation, and a
            // reload, sort or filter during the drag puts another item at the row.
            let key = (
                l.folder.parsing_name.clone(),
                folder_item.map(|it| it.parsing_name()),
            );
            if let Some((k, t)) = &*fm_core::com::lock(&last)
                && *k == key
            {
                let resolved = t.resolve();
                if let Err(e) = &resolved {
                    fm_core::diag::event(
                        "com-resolve-failed",
                        format!("drop target hresult={:#010x}", e.code().0),
                    );
                }
                return resolved.ok();
            }
            let target = match folder_item {
                Some(it) => dragdrop::item_drop_target(&l.folder, it, hwnd),
                None => dragdrop::folder_drop_target(&l.folder, hwnd),
            }
            .ok()?;
            *fm_core::com::lock(&last) = AgileReference::new(&target).ok().map(|t| (key, t));
            Some(target)
        }
    };
    // Called before the shell runs the drop, while the destination names are still free.
    let on_drop = move |pt: POINTL, data: &IDataObject| unsafe {
        let app = owner.app()?;
        if HWND(lh as *mut c_void) == (*app).list && crate::column_browser::loading(app) {
            return None;
        }
        let l = nav::listing_of(app, tab_of(app)?)?;
        let dest = usize::try_from(row_at(HWND(lh as *mut c_void), pt))
            .ok()
            .and_then(|i| l.items.get(i))
            .filter(|it| it.is_folder())
            .map_or_else(|| l.folder.parsing_name.clone(), |it| it.parsing_name());
        Some(record_drop(owner, data, dest))
    };
    // The rows move under the pointer: the target kept for the old row is dropped with the scroll.
    let scroll = edge_scroller(
        list,
        move || {
            if owner.app().is_none() {
                return RECT::default();
            }
            unsafe { list_scroll_area(HWND(lh as *mut c_void)) }
        },
        move || {
            owner.app().is_some()
                && unsafe { GetWindowLongPtrW(HWND(lh as *mut c_void), GWL_STYLE) } as u32
                    & WS_HSCROLL.0
                    != 0
        },
        move |dx, dy| unsafe {
            if owner.app().is_none() {
                return;
            }
            let list = HWND(lh as *mut c_void);
            let mut r = RECT::default();
            let top = SendMessageW(list, LVM_GETTOPINDEX, None, None).0;
            SendMessageW(
                list,
                LVM_GETITEMRECT,
                Some(WPARAM(top.max(0) as usize)),
                Some(LPARAM(&mut r as *mut _ as isize)),
            );
            let row = (r.bottom - r.top).max(16);
            SendMessageW(
                list,
                LVM_SCROLL,
                Some(WPARAM((dx * row) as usize)),
                Some(LPARAM((dy * row) as isize)),
            );
            *fm_core::com::lock(&cache) = None;
        },
    );
    // The folder row the forwarder's target is for; the folder itself (a drop on blank space or a file) is not marked.
    let mark = move |pt: Option<POINTL>| unsafe {
        let Some(app) = owner.app() else { return };
        let l = tab_of(app).and_then(|t| nav::listing_of(app, t));
        let row = pt
            .and_then(|pt| usize::try_from(row_at(HWND(lh as *mut c_void), pt)).ok())
            .filter(|&i| l.and_then(|l| l.items.get(i)).is_some_and(|it| it.is_folder()));
        set_drop_row_of(app, HWND(lh as *mut c_void), row);
    };
    let target = dragdrop::register_scrolling(
        list,
        Box::new(pick),
        Some(Box::new(on_drop)),
        Some(scroll),
        Some(Box::new(mark)),
    )
    .ok();
    LIST_DROP.with_borrow_mut(|s| s.push((list, target, None)));
}

/// Where the list scrolls for a drag at its edges: the client area below the column header.
unsafe fn list_scroll_area(list: HWND) -> RECT {
    let mut r = window_client(list);
    let header = HWND(SendMessageW(list, LVM_GETHEADER, None, None).0 as *mut c_void);
    let mut h = RECT::default();
    if IsWindowVisible(header).as_bool() && GetWindowRect(header, &mut h).is_ok() {
        let mut corner = POINT {
            x: h.left,
            y: h.bottom,
        };
        let _ = ScreenToClient(list, &mut corner);
        r.top = r.top.max(corner.y);
    }
    r
}

/// The auto scroll of a drop target on `window` (`dragdrop::AutoScroll`): zones along the edges of `area` (client
/// coordinates), sideways only while `horizontal` says the window can; `scroll(columns, rows)` moves it.
pub(crate) fn edge_scroller(
    window: HWND,
    area: impl Fn() -> RECT + Send + Sync + 'static,
    horizontal: impl Fn() -> bool + Send + Sync + 'static,
    scroll: impl Fn(i32, i32) + Send + Sync + 'static,
) -> dragdrop::AutoScroll {
    // Send + Sync throughout (0.101's implement objects): state behind a Mutex, the handle as an integer.
    let state = std::sync::Mutex::new((
        dragdrop::EdgeScroll::default(),
        dragdrop::EdgeScroll::default(),
    ));
    let scroll = std::sync::Arc::new(scroll);
    let wh = window.0 as isize;
    Box::new(move |pt| unsafe {
        let window = HWND(wh as *mut c_void);
        let mut p = POINT { x: pt.x, y: pt.y };
        let _ = ScreenToClient(window, &mut p);
        let (a, dpi, now) = (area(), GetDpiForWindow(window), std::time::Instant::now());
        let mut s = fm_core::com::lock(&state);
        let dy = s.0.step(dragdrop::edge_zone(p.y - a.top, a.bottom - a.top, dpi), now);
        let dx = s.1.step(
            if horizontal() {
                dragdrop::edge_zone(p.x - a.left, a.right - a.left, dpi)
            } else {
                0
            },
            now,
        );
        let scroll = scroll.clone();
        (dx != 0 || dy != 0)
            .then(|| Box::new(move || scroll(dx, dy)) as Box<dyn FnOnce() + Send + Sync>)
    })
}

/// Plans a drop into `dest` before it runs; what it returns gives the undo entry once the target says what it did:
/// copies and moves as a transfer, shortcuts ("Create shortcuts here", Alt or a system folder) as the .lnk files
/// that appeared. A drop that did nothing (refused, cancelled, its right-drag menu dismissed) gives an empty entry,
/// which is not recorded.
pub(crate) fn plan_drop(
    data: &IDataObject,
    dest: String,
) -> impl FnOnce(windows::Win32::System::Ole::DROPEFFECT) -> Op + use<> {
    let pairs = plan_transfer(&dragdrop::hdrop_paths(data), &dest);
    let links = shortcut_names(&dest);
    move |effect| drop_entry(effect, pairs, || new_shortcuts(&dest, &links))
}

fn drop_entry(
    effect: windows::Win32::System::Ole::DROPEFFECT,
    pairs: Vec<undo::Sent>,
    links: impl FnOnce() -> Vec<String>,
) -> Op {
    use windows::Win32::System::Ole::{DROPEFFECT_LINK, DROPEFFECT_NONE};
    if effect == DROPEFFECT_NONE {
        Op::Transfer(Vec::new())
    } else if effect == DROPEFFECT_LINK {
        Op::created(links())
    } else {
        Op::Transfer(pairs)
    }
}

/// Records a drop into `dest` for undo (`plan_drop`).
pub(crate) fn record_drop(
    owner: DropOwner,
    data: &IDataObject,
    dest: String,
) -> dragdrop::AfterDrop {
    let op = plan_drop(data, dest);
    Box::new(move |effect| {
        if let Some(app) = owner.app() {
            unsafe { (*app).undo.record(op(effect)) };
        }
    })
}

/// The .lnk file names in `dir`.
fn shortcut_names(dir: &str) -> std::collections::HashSet<String> {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return Default::default();
    };
    rd.filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.to_lowercase().ends_with(".lnk"))
        .collect()
}

/// Full paths of the .lnk files in `dir` that `before` did not list.
fn new_shortcuts(dir: &str, before: &std::collections::HashSet<String>) -> Vec<String> {
    let mut v: Vec<String> = shortcut_names(dir)
        .into_iter()
        .filter(|n| !before.contains(n))
        .map(|n| std::path::Path::new(dir).join(n).to_string_lossy().into_owned())
        .collect();
    v.sort();
    v
}

/// Drops on `window` go into the folder `at` names under the screen point: a key for it (its parsing name) and
/// where it is. One shell target per key, failures included, kept while the pointer stays on it.
/// `scroll` moves the window by rows while a drag rests at its top or bottom edge; `mark` shows where a drag would drop
/// (the screen point whose target takes it, None for none).
pub(crate) unsafe fn register_folder_drop(
    app: *mut App,
    window: HWND,
    scroll: Option<fn(HWND, i32)>,
    mark: Option<fn(HWND, Option<POINT>)>,
    at: impl Fn(*mut App, POINTL) -> Option<(String, nav::Target)> + Send + Sync + 'static,
) {
    let owner = DropOwner::new(app);
    // A key that does not resolve is cached too, or ShellFolder::parse would run on every DragOver.
    // Arc<Mutex<..>> and agile references: the callbacks must be Send + Sync for 0.101's implement objects.
    #[allow(clippy::type_complexity)] // a local drop-target cache, named once here
    let last: std::sync::Arc<
        std::sync::Mutex<Option<(String, Option<AgileReference<IDropTarget>>)>>,
    > = Default::default();
    let seen = last.clone();
    let pick = move |pt: POINTL| -> Option<IDropTarget> {
        let app = owner.app()?;
        let (key, target) = at(app, pt)?;
        if let Some((k, t)) = &*fm_core::com::lock(&last)
            && *k == key
        {
            return t.as_ref().and_then(|t| t.resolve().ok());
        }
        let pidl = match target {
            nav::Target::Pidl(p) | nav::Target::Search(_, p) => Some(p),
            nav::Target::Name(n) => fm_core::ShellFolder::parse(&n).ok().map(|f| f.pidl),
        };
        let t = pidl.and_then(|p| unsafe { dragdrop::pidl_drop_target(&p, (*app).hwnd) }.ok());
        *fm_core::com::lock(&last) =
            Some((key, t.as_ref().and_then(|t| AgileReference::new(t).ok())));
        t
    };
    // The forwarder calls this only while a target is current, which is the one picked for the last key.
    let on_drop = move |_: POINTL, data: &IDataObject| {
        owner.app()?;
        let dest = fm_core::com::lock(&seen).as_ref().map(|(k, _)| k.clone())?;
        // A Home tile can be a file: a drop on it opens the file with the dropped items and copies nothing.
        std::path::Path::new(&dest).is_dir().then(|| record_drop(owner, data, dest))
    };
    let wh = window.0 as isize;
    let scroll = scroll.map(|f| {
        edge_scroller(
            window,
            move || {
                if owner.app().is_some() {
                    unsafe { window_client(HWND(wh as *mut c_void)) }
                } else {
                    RECT::default()
                }
            },
            || false,
            move |_, dy| {
                if owner.app().is_some() {
                    f(HWND(wh as *mut c_void), dy);
                }
            },
        )
    });
    let mark = mark.map(|f| {
        Box::new(move |pt: Option<POINTL>| {
            if owner.app().is_none() {
                return;
            }
            f(
                HWND(wh as *mut c_void),
                pt.map(|p| POINT { x: p.x, y: p.y }),
            )
        }) as dragdrop::Mark
    });
    let _ = dragdrop::register_scrolling(
        window,
        Box::new(pick),
        Some(Box::new(on_drop)),
        scroll,
        mark,
    );
}

unsafe fn window_client(window: HWND) -> RECT {
    let mut r = RECT::default();
    let _ = GetClientRect(window, &mut r);
    r
}

/// Scrolls the sidebar by `rows` the way its mouse wheel does (one notch is three rows).
fn scroll_sidebar(window: HWND, rows: i32) {
    unsafe {
        SendMessageW(
            window,
            WM_MOUSEWHEEL,
            Some(WPARAM(((-rows * 40) as i16 as u16 as usize) << 16)),
            Some(LPARAM(0)),
        )
    };
}

/// Scrolls the Home page by `rows` as its scroll bar's line buttons do.
fn scroll_home(window: HWND, rows: i32) {
    let cmd = if rows < 0 { SB_LINEUP } else { SB_LINEDOWN };
    for _ in 0..rows.abs() {
        unsafe {
            SendMessageW(
                window,
                WM_VSCROLL,
                Some(WPARAM(cmd.0 as usize)),
                Some(LPARAM(0)),
            )
        };
    }
}

/// Drop targets on the sidebar rows, the crumbs, the tabs and the Home tiles.
#[allow(clippy::needless_borrow)] // the explicit borrow of a raw-pointer field silences rustc's dangerous_implicit_autorefs
pub(crate) unsafe fn register_folder_drops(app: *mut App) {
    register_folder_drop(
        app,
        (*app).sidebar,
        Some(scroll_sidebar),
        Some(sidebar::drag_mark),
        |app, pt| unsafe {
            let s = (*app).sidebar;
            // A bookmark that has not answered takes no drop: asking it for a target would hold the window up.
            let row =
                sidebar::row_at_screen(s, pt.x, pt.y).filter(|&i| !sidebar::is_plain(s, i))?;
            let t = sidebar::target(s, row);
            (!t.is_empty()).then(|| (t.clone(), nav::Target::Name(t)))
        },
    );
    register_folder_drop(
        app,
        (*app).crumbs,
        None,
        Some(breadcrumb::drag_mark),
        |app, pt| unsafe {
            // The bar shows the destination while loading (as CN_CRUMB ignores clicks then).
            if cur(app).loading.is_some() {
                return None;
            }
            let c = cur(app).crumbs.get(breadcrumb::crumb_at_screen((*app).crumbs, pt.x, pt.y)?)?;
            // Archive crumbs have no pidl: no drop.
            Some((c.parsing.clone(), nav::Target::Pidl(c.pidl.clone()?)))
        },
    );
    register_folder_drop(app, (*app).strip, None, None, |app, pt| unsafe {
        let hit = tabs::tab_at_screen((*app).strip, pt.x, pt.y);
        tabs::drag_hover((*app).strip, hit);
        let src = (&(*app).tabs).get(hit?)?.source.as_ref()?;
        // Archive and Search tabs switch on hover but take no drop.
        match src {
            Source::Shell(_) | Source::Browser(_) => Some((src.parsing_name(), src.location())),
            _ => None,
        }
    });
    register_folder_drop(
        app,
        (*app).home,
        Some(scroll_home),
        Some(home::drag_mark),
        |app, pt| unsafe {
            // The tile's parsing name, not Entry::abs (a child of the virtual Home folder).
            let key = home::tile_key_at_screen((*app).home, pt.x, pt.y)?;
            Some((key.clone(), nav::Target::Name(key)))
        },
    );
}

/// Screen point for a keyboard-opened menu: under the focused item's label when it is in view, else the list's
/// top-left corner (as Explorer does).
unsafe fn menu_point(list: HWND, item: Option<usize>) -> POINT {
    let mut client = RECT::default();
    let _ = GetClientRect(list, &mut client);
    let mut r = RECT {
        left: LVIR_LABEL as i32,
        ..Default::default()
    };
    let labelled = item.is_some_and(|i| {
        SendMessageW(
            list,
            LVM_GETITEMRECT,
            Some(WPARAM(i)),
            Some(LPARAM(&mut r as *mut _ as isize)),
        )
        .0 != 0
    });
    let mut pt = if labelled && r.bottom > client.top && r.top < client.bottom {
        POINT {
            x: r.left,
            y: r.bottom.min(client.bottom),
        }
    } else {
        POINT {
            x: client.left,
            y: client.top,
        }
    };
    let _ = ClientToScreen(list, &mut pt);
    pt
}

/// The shell context menu for the selection (`on_item`) or the folder background, at `at` (screen) or the cursor.
/// On the Home page our own entry on folders is "Unpin from Home" (pinned) or "Pin to Home" (frequent); elsewhere
/// "Pin to Home".
pub(crate) unsafe fn show_menu(app: *mut App, on_item: bool, at: Option<POINT>) {
    crate::column_browser::cancel_pending_menu(app);
    if (*app).active_menu.is_some() {
        return;
    }
    let _op = crate::watchdog::op("context menu");
    let pt = at.unwrap_or_else(|| {
        let mut pt = POINT::default();
        let _ = GetCursorPos(&mut pt);
        pt
    });
    if let Some(Source::Archive(_)) = source(app) {
        return source::archive_menu(app, pt);
    }
    if let Some(Source::Sftp(_)) = source(app) {
        return crate::sftp_view::menu(app, on_item, pt);
    }
    if !on_item && listing(app).is_some_and(nav::is_home) {
        return home_menu(app, pt);
    }
    let Some(snapshot) = crate::context_menu::Snapshot::capture(app, on_item) else {
        return;
    };
    // Shift+F10 follows the normal preference; only Shift + mouse requests
    // extended Shell verbs. A missing provider may fall back to the own menu.
    match crate::context_menu::menu_route(
        true,
        (*app).profile.collapse_windows_menu,
        at.is_none() && GetKeyState(VK_SHIFT.0 as i32) < 0,
    ) {
        crate::context_menu::MenuRoute::Extended => native_menu(app, on_item, pt, &snapshot, true),
        crate::context_menu::MenuRoute::Expanded => {
            if !native_menu_inner(app, on_item, pt, &snapshot, false, true) && snapshot.current(app)
            {
                crate::context_menu::list_provider::filebox_menu(app, on_item, pt, &snapshot);
            }
        }
        crate::context_menu::MenuRoute::Own => {
            crate::context_menu::list_provider::filebox_menu(app, on_item, pt, &snapshot)
        }
    }
}

/// Explicit native provider, with Filebox's existing overrides, undo and Shell message handling.
pub(crate) unsafe fn native_menu(
    app: *mut App,
    on_item: bool,
    pt: POINT,
    snapshot: &crate::context_menu::Snapshot,
    extended: bool,
) {
    let _ = native_menu_inner(app, on_item, pt, snapshot, extended, false);
}

/// True once a native provider was acquired (even if the user cancels);
/// false only when creation fails, so the default route can fall back.
unsafe fn native_menu_inner(
    app: *mut App,
    on_item: bool,
    pt: POINT,
    snapshot: &crate::context_menu::Snapshot,
    extended: bool,
    expanded: bool,
) -> bool {
    if !snapshot.current(app) {
        return true;
    }
    let hwnd = (*app).hwnd;
    let sel = snapshot.indices();
    let menu = if on_item {
        selection_menu(app, &sel)
    } else if let Some(l) = listing(app) {
        ContextMenu::for_background(&l.folder, hwnd).ok()
    } else if let Some(Source::Search(search)) = source(app)
        && search.color.is_none()
    {
        // Search background: the searched folder's own background menu (its Paste, New and Properties
        // act on that folder), so Shift+right-click and the Windows menu entry are never a dead key.
        ShellFolder::from_pidl(&search.root)
            .ok()
            .and_then(|folder| ContextMenu::for_background(&folder, hwnd).ok())
    } else {
        None
    };
    let Some(mut menu) = menu else { return false };
    if !snapshot.current(app) {
        return true;
    }
    let home = listing(app).is_some_and(nav::is_home);
    let search = matches!(source(app), Some(Source::Search(_)));
    let local = listing(app).is_some_and(|l| {
        !nav::is_home(l)
            && ui::is_fs_path(&l.folder.parsing_name)
            && !fm_core::menu::in_recycle_bin(&l.folder.parsing_name)
    });
    // The native mode still only offers one window, or up to MAX_TABS
    // openable folders. Resolve owned names before the menu pumps messages.
    let opens = if on_item {
        folder_targets(app, &sel)
    } else {
        Vec::new()
    };
    let (tab_entry, window_entry) = folder_entries(opens.len());
    let location = if on_item {
        location_target(app, &sel, home)
    } else {
        None
    };
    if !snapshot.current(app) {
        return true;
    }
    let context = crate::context_menu::list_provider::menu_context(
        home,
        search,
        on_item,
        crate::context_menu::list_provider::selected_folders(app, on_item, &sel, home, tab_entry),
        sel.len(),
    );
    let mut own: Vec<(&'static str, Entry)> = Vec::new();
    if expanded && window_entry {
        // A folder's normal Open should continue in Filebox, not launch Explorer.
        own.push((
            "cmd.enter",
            Entry::new(CMD_ENTER as usize, tr("tb.action_open"), 0xE8E5),
        ));
    }
    let mut add_open = |key, id, label, glyph| {
        if expanded {
            own.push((key, Entry::new(id, label, glyph)));
        } else {
            menu.add_after_open(id, label);
        }
    };
    if tab_entry {
        add_open("cmd.open_tab", OPEN_TAB, tr("side.open_tab"), 0xE8A7);
    }
    if window_entry {
        add_open(
            "cmd.new_window",
            OPEN_WINDOW,
            tr("side.open_window"),
            0xE8A7,
        );
    }
    if location.is_some() {
        add_open(
            "cmd.open_location",
            OPEN_LOCATION,
            tr("menu.list.open_location"),
            0xE7B7,
        );
    }
    if on_item {
        for verb in ["opennewtab", "opennewwindow", "opennewprocess"] {
            menu.hide_verb(verb);
        }
    }
    let folders = listing(app)
        .is_some_and(|l| sel.iter().filter_map(|&i| l.items.get(i)).any(|i| i.is_folder()));
    let pinned = home
        && listing(app).is_some_and(|l| {
            let tiles = l.home.as_ref().map_or(&[][..], |c| &c.tiles[..]);
            let pinned_key =
                |k: &str| tiles.iter().any(|t| t.pinned && t.key.eq_ignore_ascii_case(k));
            sel.iter()
                .filter_map(|&i| l.items.get(i))
                .any(|i| i.is_folder() && pinned_key(&i.parsing_name()))
        });
    let pin = if pinned {
        (
            "cmd.unpin",
            Entry::new(CMD_PIN as usize, tr("menu.list.unpin_home"), 0xE77A),
        )
    } else {
        (
            "cmd.pin",
            Entry::new(
                CMD_PIN as usize,
                &ui::hinted("menu.more.pin_home", "Ctrl+D"),
                0xE718,
            ),
        )
    };
    if (on_item && folders) || (expanded && !on_item && local) {
        own.push(pin);
    }
    if on_item && several_to_rename(app).is_some() {
        own.push((
            "cmd.rename_several",
            Entry::new(
                CMD_RENAME_SEVERAL as usize,
                &ui::hinted("menu.list.rename_several", "Shift+F2"),
                0xE8AC,
            ),
        ));
    }
    if expanded && on_item && (local || search) {
        own.push((
            "cmd.copy_path",
            Entry::new(CMD_COPY_PATH as usize, tr("menu.list.copy_path"), 0xE8C8),
        ));
        if snapshot.has_other()
            && dual::other_tab(app).and_then(|t| nav::listing_of(app, t)).is_some_and(|l| {
                !nav::is_home(l)
                    && ui::is_fs_path(&l.folder.parsing_name)
                    && !fm_core::menu::in_recycle_bin(&l.folder.parsing_name)
            })
        {
            own.extend([
                (
                    "cmd.copy_to_other",
                    Entry::new(
                        CMD_COPY_TO_OTHER as usize,
                        tr("menu.more.copy_to_other"),
                        0xE8B0,
                    ),
                ),
                (
                    "cmd.move_to_other",
                    Entry::new(
                        CMD_MOVE_TO_OTHER as usize,
                        tr("menu.more.move_to_other"),
                        0xE8AB,
                    ),
                ),
            ]);
        }
    }
    if on_item && !home && crate::own_cols::can_copy(app) {
        own.push((
            "cmd.copy_sha256",
            Entry::new(
                CMD_COPY_SHA256 as usize,
                tr("menu.list.copy_sha256"),
                0xE8C8,
            ),
        ));
    }
    if on_item && !home && crate::tags::selection(app).is_some() {
        own.push((
            "cmd.tags",
            Entry::new(CMD_TAGS as usize, tr("menu.list.tags"), 0xE8EC),
        ));
        if crate::tags::can_remove(app) {
            own.push((
                "cmd.remove_tags",
                Entry::new(
                    CMD_REMOVE_TAGS as usize,
                    tr("menu.list.remove_tags"),
                    0xE894,
                ),
            ));
        }
    }
    // Native background menus retain Filebox's view/sort/refresh and clipboard
    // overrides. Search uses its native destination for Paste/New, not an
    // accidental selection in the results. Terminal uses Filebox's chosen app.
    if !on_item && !home && (listing(app).is_some() || expanded && search) {
        let mut background = crate::context_menu::list_provider::presentation_entries(app);
        background.extend([
            ("-", Entry::sep()),
            (
                "cmd.refresh",
                Entry::new(
                    CMD_REFRESH as usize,
                    &ui::hinted("menu.list.refresh", "F5"),
                    0xE72C,
                ),
            ),
        ]);
        if listing(app).is_some() {
            let clipboard = commands::clipboard_has_files();
            background.extend([
                (
                    "cmd.paste",
                    Entry::new(
                        CMD_PASTE as usize,
                        &ui::hinted("menu.list.paste", "Ctrl+V"),
                        0xE77F,
                    )
                    .enabled(clipboard),
                ),
                (
                    "cmd.paste_shortcut",
                    Entry::new(
                        CMD_PASTE_SHORTCUT as usize,
                        tr("menu.list.paste_shortcut"),
                        0,
                    )
                    .enabled(clipboard),
                ),
            ]);
        }
        if local {
            if expanded {
                background.push((
                    "cmd.new_folder",
                    Entry::new(CMD_NEW_FOLDER as usize, tr("menu.new.folder"), 0xE8F4),
                ));
            }
            background.push((
                "cmd.terminal",
                crate::context_menu::list_provider::terminal_entry((*app).profile.terminal),
            ));
        }
        own.splice(0..0, background);
    }
    if on_item
        && !home
        && let [i] = sel[..]
        && listing(app)
            .and_then(|l| l.items.get(i))
            .is_some_and(|it| runs_elevated(&it.file_name()))
    {
        own.insert(
            0,
            (
                "cmd.run_as_admin",
                Entry::new(
                    CMD_RUN_AS as usize,
                    &ui::hinted("menu.list.run_as_admin", "Ctrl+Shift+Enter"),
                    0xEA18,
                ),
            ),
        );
    }
    if !on_item && bin_has_items(app) && !menu.has_verb("undelete") {
        own.push((
            "cmd.restore_all",
            Entry::new(
                CMD_RESTORE_ALL as usize,
                tr("menu.more.restore_all"),
                0xE777,
            ),
        ));
    }
    let mut own: Vec<Entry> = if expanded {
        crate::context_menu::arrange(context, own)
    } else {
        own.into_iter().map(|(_, e)| e).collect()
    };
    // A preset may hide an own entry or nest it in a group. Suppress the
    // equivalent Shell verb only if its replacement is actually present.
    for (id, verb) in [
        (CMD_ENTER, "open"),
        (CMD_ENTER, "explore"),
        (CMD_PASTE, "paste"),
        (CMD_PASTE_SHORTCUT, "pastelink"),
        (CMD_RUN_AS, "runas"),
        (CMD_PIN, if pinned { "unpinfromhome" } else { "pintohome" }),
    ] {
        if contains_own_command(&own, id as usize) {
            menu.hide_verb(verb);
        }
    }
    if !own.is_empty() {
        own.push(Entry::sep());
    }
    if !snapshot.current(app) {
        return true;
    }
    // The shell's Paste runs inside show_in, into the one selected folder or the background's folder (for
    // Search, the searched folder): what it may create is read now, while the names are still free. The
    // clipboard sequence is taken before that read, so a change during or after it cancels the paste
    // pick instead of pasting other files under this plan's undo record.
    let paste_seq = crate::context_menu::clipboard_sequence();
    let paste_dest = match source(app) {
        Some(Source::Shell(l)) => match (on_item, sel.as_slice()) {
            (true, [i]) => l.items.get(*i).filter(|it| it.is_folder()).map(|it| it.parsing_name()),
            (true, _) => None,
            (false, _) => Some(l.folder.parsing_name.clone()),
        },
        Some(Source::Search(search)) => match (on_item, sel.as_slice()) {
            (true, [i]) => {
                search.rows.get(*i).filter(|r| r.is_folder).map(|r| r.item.parsing_name())
            }
            (true, _) => None,
            (false, _) if search.color.is_none() => Some(search.root_parsing.clone()),
            (false, _) => None,
        },
        _ => None,
    };
    // Reading the folder can hang on a slow share: only when there is something to paste.
    let paste_pairs = paste_dest
        .filter(|_| commands::clipboard_has_files())
        .map(|d| plan_transfer(&dragdrop::clipboard_paths(), &d))
        .unwrap_or_default();
    // What New will be told apart from: the menu pumps messages, and the change watch may reload the listing with the
    // new item before the pick returns.
    let before = if on_item {
        None
    } else {
        commands::names_now(app)
    };
    // The clipboard snapshot guards paste picks only: copying elsewhere while the menu is open does
    // not cancel Open, Properties or any other pick.
    let picked = track_menu_checked(
        app,
        menu,
        &own,
        pt,
        extended,
        || dual::command_gate(app, false) && snapshot.current(app),
        || crate::context_menu::clipboard_sequence() == paste_seq,
    );
    match picked {
        Ok(Picked::Rename) if snapshot.current(app) && snapshot.focused_selected() => {
            begin_rename(app)
        }
        Ok(Picked::Own(OPEN_LOCATION)) if snapshot.current(app) => {
            if let Some(path) = location {
                open_location(app, &path);
            }
        }
        Ok(Picked::Own(OPEN_TAB)) if snapshot.current(app) => {
            for p in opens.into_iter().take(MAX_TABS) {
                nav::new_tab(app, nav::Target::Name(p), false, None);
            }
        }
        Ok(Picked::Own(OPEN_WINDOW)) if snapshot.current(app) => {
            if let [p] = &opens[..] {
                instance::open_new_window(p);
            }
        }
        Ok(Picked::Own(id)) if home && id == CMD_PIN as usize && snapshot.current(app) => {
            verb_on_selection(
                app,
                if pinned { "unpinfromhome" } else { "pintohome" },
                false,
            );
            panes::sidebar_changed(app);
            SetTimer(Some(hwnd), TIMER_REFRESH, 300, None);
        }
        Ok(Picked::Own(id)) if id == CMD_ENTER as usize && snapshot.current(app) => {
            if let Some(i) = snapshot.one() {
                source::activate(app, i);
            }
        }
        Ok(Picked::Own(id)) if id == CMD_PIN as usize && !on_item && snapshot.current(app) => {
            crate::context_menu::list_provider::pin_background(app, snapshot);
        }
        Ok(Picked::Own(id)) if snapshot.current(app) && id >= SORT_BASE => {
            commands::pick_sort(app, id - SORT_BASE)
        }
        Ok(Picked::Own(id)) if snapshot.current(app) && id >= VIEW_BASE => {
            commands::pick_view(app, id - VIEW_BASE)
        }
        Ok(Picked::Own(id))
            if snapshot.current(app)
                && (id == CMD_PASTE as usize || id == CMD_PASTE_SHORTCUT as usize)
                && crate::context_menu::clipboard_sequence() != paste_seq =>
        {
            let _ = MessageBeep(MB_OK);
        }
        Ok(Picked::Own(id)) if snapshot.current(app) => on_command(app, id as u16),
        // As the Delete key: to the bin and into the undo log; Shift held at the click deletes for good, as in Explorer.
        Ok(Picked::Delete) if snapshot.current(app) => {
            verb_on_selection(app, "delete", GetKeyState(VK_SHIFT.0 as i32) < 0);
            if home {
                SetTimer(Some(hwnd), TIMER_REFRESH, 300, None);
            }
        }
        Ok(Picked::New) => {
            if let Some(before) = before {
                commands::new_item_made(app, before);
            }
        }
        Ok(Picked::SentToZip) => commands::zip_expected(app),
        Ok(Picked::Invoked(verb)) if verb.eq_ignore_ascii_case("paste") => {
            (*app).undo.record(Op::Transfer(paste_pairs));
            if home {
                SetTimer(Some(hwnd), TIMER_REFRESH, 300, None);
            }
        }
        // The shell's own entries can change Home (add to or remove from Favorites, remove from the list).
        Ok(Picked::Invoked(_)) if home => {
            SetTimer(Some(hwnd), TIMER_REFRESH, 300, None);
        }
        _ => {}
    }
    true
}

fn contains_own_command(entries: &[Entry], id: usize) -> bool {
    entries.iter().any(|e| {
        if e.sub.is_empty() {
            e.id == id
        } else {
            contains_own_command(&e.sub, id)
        }
    })
}

/// Shows the shell's `menu` with `own` entries above it at `pt` and runs a shell command picked. The menu stays in
/// `active_menu` meanwhile: a command may still be running (InvokeCommand pumps) after the pick.
pub(crate) unsafe fn track_menu(
    app: *mut App,
    menu: ContextMenu,
    own: &[Entry],
    pt: POINT,
) -> Result<Picked> {
    track_menu_checked(
        app,
        menu,
        own,
        pt,
        GetKeyState(VK_SHIFT.0 as i32) < 0,
        || true,
        || true,
    )
}

pub(crate) unsafe fn track_menu_checked(
    app: *mut App,
    menu: ContextMenu,
    own: &[Entry],
    pt: POINT,
    extended: bool,
    valid: impl Fn() -> bool,
    paste_current: impl Fn() -> bool,
) -> Result<Picked> {
    let hwnd = (*app).hwnd;
    let mut bitmaps = Vec::new();
    let hmenu = ui::build_menu(hwnd, own, &mut bitmaps);
    if hmenu.is_invalid() {
        return Ok(Picked::Cancelled);
    }
    let at = GetMenuItemCount(Some(hmenu)).max(0) as u32;
    (*app).active_menu = Some(menu);
    let picked = (*app)
        .active_menu
        .as_ref()
        .map_or(Err(windows::Win32::Foundation::E_UNEXPECTED.into()), |m| {
            m.show_in_checked(hwnd, hmenu, at, pt.x, pt.y, extended, valid, paste_current)
        });
    (*app).active_menu = None;
    let _ = DestroyMenu(hmenu);
    for b in bitmaps {
        let _ = DeleteObject(b.into());
    }
    picked
}

const HOME_RECENT: usize = 0x3001;
const HOME_FREQUENT: usize = 0x3002;
/// "Open file location", our entry in the shell's menu (an id of `ContextMenu::add_after_open`).
pub(crate) const OPEN_LOCATION: usize = 0x3003;
const HOME_CLOUD: usize = 0x3006;

/// The Recycle Bin's own place.
const RECYCLE_BIN: &str = "::{645FF040-5081-101B-9F08-00AA002F954E}";

/// What "Restore all items" acts on: when the Recycle Bin is the folder shown, every item of it, the `shown` rows and
/// those a filter holds back (`held`); elsewhere nothing.
fn restore_all_items<'a>(
    folder: &str,
    shown: &'a [ShellItem],
    held: &'a [ShellItem],
) -> Vec<&'a ShellItem> {
    if folder.eq_ignore_ascii_case(RECYCLE_BIN) {
        shown.iter().chain(held).collect()
    } else {
        Vec::new()
    }
}

/// The Recycle Bin is open, loaded and not empty (what its background menu and More offer "Restore all items" for).
pub(crate) unsafe fn bin_has_items(app: *mut App) -> bool {
    cur(app).loading.is_none()
        && listing(app).is_some_and(|l| {
            l.folder.parsing_name.eq_ignore_ascii_case(RECYCLE_BIN)
                && !(l.items.is_empty() && l.held.is_empty())
        })
}

/// Restore all items: the shell's own `undelete` on every item of the open Recycle Bin, as Windows does it (no
/// question first; deleting the files again undoes it). The change watch shows the emptied bin.
pub(crate) unsafe fn restore_all(app: *mut App) {
    let hwnd = (*app).hwnd;
    // The menu holds its own references: the listing is let go before invoke_verb pumps messages (a reload may replace it).
    let menu = if bin_has_items(app) {
        listing(app).and_then(|l| {
            ContextMenu::for_items(
                &l.folder,
                &restore_all_items(&l.folder.parsing_name, &l.items, &l.held),
                hwnd,
            )
            .ok()
        })
    } else {
        None
    };
    let done = menu.is_some_and(|m| m.invoke_verb(hwnd, "undelete", false).is_ok());
    if done {
        SetTimer(Some(hwnd), TIMER_REFRESH, 300, None);
    } else {
        let _ = MessageBeep(MB_OK);
    }
}

/// "Open in new tab" and "Open in new window", our entries after the shell's Open on folders.
pub(crate) const OPEN_TAB: usize = 0x3004;
pub(crate) const OPEN_WINDOW: usize = 0x3005;
/// Several folders open one tab each, at most this many, as Explorer does.
pub(crate) const MAX_TABS: usize = 15;

/// Which of the two entries a menu over `folders` selected folders (all the selection) shows: both for one folder, the
/// tab alone for several (a window per folder would be a flood), none for nothing.
fn folder_entries(folders: usize) -> (bool, bool) {
    (folders > 0, folders == 1)
}

/// The parsing names of the selected `rows` when every one of them is a folder (a real one, a drive, a search result
/// that is one); empty when any is not. shortcut: past 64 rows nothing is offered (each row is asked for its attributes
/// on the UI thread); raise if a bigger selection of folders ever matters.
pub(crate) unsafe fn folder_targets(app: *mut App, rows: &[usize]) -> Vec<String> {
    if rows.len() > 64 {
        return Vec::new();
    }
    // Own the selected ShellItem objects before calling a provider: GetAttributesOf and parsing_name can pump.
    // The caller validates its menu snapshot after this returns.
    let items: Option<Vec<(ShellItem, Option<bool>)>> = match source(app) {
        Some(Source::Shell(l)) => {
            rows.iter().map(|&i| l.items.get(i).cloned().map(|it| (it, None))).collect()
        }
        Some(Source::Search(s)) => rows
            .iter()
            .map(|&i| s.rows.get(i).map(|r| (r.item.clone(), Some(r.is_folder))))
            .collect(),
        _ => None,
    };
    let names = items.and_then(|items| {
        items
            .into_iter()
            .map(|(item, folder)| {
                folder.unwrap_or_else(|| item.is_folder()).then(|| item.parsing_name())
            })
            .collect()
    });
    openable_folders(names)
}

/// The folders `names` (None: not all folders) when every one opens in a tab: none is nameless or a Recycle Bin item
/// (a deleted folder is restored, not browsed into a new tab).
fn openable_folders(names: Option<Vec<String>>) -> Vec<String> {
    names
        .filter(|n| n.iter().all(|p| !p.is_empty() && !fm_core::menu::in_recycle_bin(p)))
        .unwrap_or_default()
}

/// Whether the menu of `rows` offers "Open file location" for the item at `path`: one search result, or one file of
/// Home's recent and favorite lists (`folder` says it is a folder; Home's folders open as they are). Not a shortcut: the
/// shell's menu has an entry of that name for its target. Not a member of an archive (a folder above it is a file; only
/// one with an extension is asked, so a plain or network path costs nothing): its folder would open inside the archive
/// with nothing selected.
fn offers_location(rows: usize, path: &str, folder: bool, home: bool) -> bool {
    let parent = std::path::Path::new(path).parent().is_some_and(|p| !p.as_os_str().is_empty());
    rows == 1
        && ui::is_fs_path(path)
        && parent
        && !path.to_lowercase().ends_with(".lnk")
        && !(home && folder)
        && !std::path::Path::new(path)
            .ancestors()
            .skip(1)
            .any(|a| a.extension().is_some() && a.is_file())
}

/// The path "Open file location" would show in the menu of the selected `rows`.
pub(crate) unsafe fn location_target(app: *mut App, rows: &[usize], home: bool) -> Option<String> {
    let (item, folder) = match source(app)? {
        Source::Search(s) => {
            let r = s.rows.get(*rows.first()?)?;
            (r.item.clone(), Some(r.is_folder))
        }
        Source::Shell(l) if home => (l.items.get(*rows.first()?)?.clone(), None),
        _ => return None,
    };
    let path = item.parsing_name();
    offers_location(
        rows.len(),
        &path,
        folder.unwrap_or_else(|| item.is_folder()),
        home,
    )
    .then_some(path)
}

/// Opens the folder that holds `path` in the active tab with the item selected and in view (what `--select` does in a
/// new tab); Back returns to where the menu was opened.
pub(crate) unsafe fn open_location(app: *mut App, path: &str) {
    let Some(parent) =
        std::path::Path::new(path).parent().map(|p| p.to_string_lossy().into_owned())
    else {
        return;
    };
    cur(app).select_after = vec![path.to_string()];
    nav::go(app, nav::Target::Name(parent), nav::History::Push);
}

/// Home's background menu: the shell offers none, so it is all ours.
unsafe fn home_menu(app: *mut App, pt: POINT) {
    let Some(snapshot) = crate::context_menu::Snapshot::capture(app, false) else {
        return;
    };
    let p = &(*app).profile;
    let entries = vec![
        (
            "cmd.refresh",
            Entry::new(
                CMD_REFRESH as usize,
                &ui::hinted("menu.list.refresh", "F5"),
                0xE72C,
            ),
        ),
        ("-", Entry::sep()),
        (
            "cmd.home_recent",
            Entry {
                checked: p.show_recent,
                ..Entry::new(HOME_RECENT, tr("menu.list.show_recent"), 0)
            },
        ),
        (
            "cmd.home_frequent",
            Entry {
                checked: p.show_frequent,
                ..Entry::new(HOME_FREQUENT, tr("menu.list.show_frequent"), 0)
            },
        ),
        (
            "cmd.home_cloud",
            Entry {
                checked: p.show_cloud_files,
                ..Entry::new(HOME_CLOUD, tr("menu.list.show_cloud"), 0)
            },
        ),
        ("-", Entry::sep()),
        (
            "cmd.folder_options",
            Entry::new(
                CMD_SETTINGS as usize,
                tr("menu.more.folder_options"),
                0xE713,
            ),
        ),
    ];
    let entries = crate::context_menu::arrange("context.home.background", entries);
    let picked = ui::pick_entries(app, &entries, pt.x, pt.y);
    if !snapshot.current(app) {
        return;
    }
    match picked {
        Some(HOME_RECENT) => folder_options::toggle(app, true),
        Some(HOME_FREQUENT) => folder_options::toggle(app, false),
        Some(HOME_CLOUD) => folder_options::flip(app, |p| p.show_cloud_files = !p.show_cloud_files),
        Some(id) => on_command(app, id as u16),
        None => {}
    }
}

/// Context-menu ids of the View and Sort by submenu entries: the command bar's ids plus these.
pub(crate) const VIEW_BASE: usize = 0x1000;
pub(crate) const SORT_BASE: usize = 0x2000;

/// Ctrl+D and the menus' "Pin to Home": the shell's canonical "pintohome" verb on the selected folders, or on the
/// current folder when nothing is selected. Beeps when there is nothing to pin or the shell refuses.
pub(crate) unsafe fn pin_to_home(app: *mut App) {
    let hwnd = (*app).hwnd;
    let menu = (|| {
        // While a navigation is in flight the listing is the place being left.
        if cur(app).loading.is_some() {
            return None;
        }
        let l = listing(app)?;
        let sel = selected_indices((*app).list);
        if sel.is_empty() {
            let (parent, item) = ShellFolder::split_pidl(&l.folder.pidl)?;
            return ContextMenu::for_items(&parent, &[&item], hwnd).ok();
        }
        let folders: Vec<&ShellItem> =
            sel.iter().filter_map(|&i| l.items.get(i)).filter(|i| i.is_folder()).collect();
        if folders.is_empty() {
            return None;
        }
        ContextMenu::for_items(&l.folder, &folders, hwnd).ok()
    })();
    match menu.map(|m| m.invoke_verb(hwnd, "pintohome", false)) {
        Some(Ok(())) => panes::sidebar_changed(app),
        _ => {
            let _ = MessageBeep(MB_OK);
        }
    }
}

/// While the active tab loads: eight placeholder rows (an icon square, a name bar, two detail bars under the
/// second and third columns) in the selection color washed toward the surface, alternating between two shades.
unsafe fn draw_skeleton(app: *mut App, list: HWND, hdc: HDC) {
    let t = &(*app).theme;
    let dpi = GetDpiForWindow(list) as i32;
    let sc = |v: i32| v * dpi / 96;
    let mut client = RECT::default();
    let _ = GetClientRect(list, &mut client);
    let w = client.right;
    let header = HWND(SendMessageW(list, LVM_GETHEADER, None, None).0 as *mut c_void);
    let mut top = client.top + sc(4);
    let mut cols = Vec::new();
    if !header.is_invalid() && IsWindowVisible(header).as_bool() {
        let mut hr = RECT::default();
        let _ = GetWindowRect(header, &mut hr);
        top += hr.bottom - hr.top;
        let n = SendMessageW(header, HDM_GETITEMCOUNT, None, None).0.max(0) as usize;
        for i in 0..n.min(3) {
            let mut r = RECT::default();
            SendMessageW(
                header,
                HDM_GETITEMRECT,
                Some(WPARAM(i)),
                Some(LPARAM(&mut r as *mut _ as isize)),
            );
            cols.push(r);
        }
    }
    // Contrast: a steady system-color bar, no pulse.
    let color = t.contrast.map_or_else(
        || {
            theme::blend(
                t.selection,
                t.surface,
                if (*app).pulse { 0.75 } else { 0.5 },
            )
        },
        |c| c.gray,
    );
    let (row, pad) = (sc(28), sc(12));
    // Name bar up to the second column; detail bars at the second and third (or at 55% / 75% without a header).
    let name_right = cols.get(1).map_or(w, |c| c.left - pad);
    let details: Vec<(i32, i32)> = match (cols.get(1), cols.get(2)) {
        (Some(a), Some(b)) => vec![(a.left + pad, a.right - pad), (b.left + pad, b.right - pad)],
        _ => vec![(w * 55 / 100, w), (w * 75 / 100, w)],
    };
    for r in 0..8 {
        let cy = top + r * row + row / 2;
        let bar = |left: i32, right: i32, h: i32| RECT {
            left,
            top: cy - h / 2,
            right: right.max(left),
            bottom: cy + h / 2,
        };
        theme::fill_round(hdc, &bar(pad, pad + sc(16), sc(16)), color, sc(4));
        let x = pad + sc(28);
        theme::fill_round(
            hdc,
            &bar(x, (x + w * 40 / 100).min(name_right), sc(10)),
            color,
            sc(10),
        );
        for &(left, right) in &details {
            theme::fill_round(
                hdc,
                &bar(left, (left + w * 15 / 100).min(right), sc(10)),
                color,
                sc(10),
            );
        }
    }
}

/// Keys of the list, and the keys the Home page passes on.
pub(crate) unsafe fn on_key(app: *mut App, key: VIRTUAL_KEY) {
    let ctrl = GetKeyState(VK_CONTROL.0 as i32) < 0;
    let shift = GetKeyState(VK_SHIFT.0 as i32) < 0;
    match key {
        // Windows 11 Explorer: Backspace goes Back (Alt+Up goes up).
        VK_BACK => nav::go_back(app),
        VK_F2
            if matches!(
                source(app),
                Some(Source::Shell(_) | Source::Search(_) | Source::Archive(_) | Source::Sftp(_))
            ) =>
        {
            begin_rename(app)
        }
        VK_DELETE => verb_on_selection(app, "delete", shift),
        VK_C if ctrl && !shift => verb_on_selection(app, "copy", false),
        VK_X if ctrl => verb_on_selection(app, "cut", false),
        VK_V if ctrl => verb_on_background(app, "paste"),
        VK_A if ctrl => set_item_state((*app).list, usize::MAX, LVIS_SELECTED, LVIS_SELECTED),
        _ => {}
    }
}

/// File types Explorer offers "Run as administrator" on (their classes carry the runas verb).
pub(crate) fn runs_elevated(name: &str) -> bool {
    std::path::Path::new(name)
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| {
            ["exe", "bat", "cmd", "com", "msi", "msc"]
                .iter()
                .any(|x| e.eq_ignore_ascii_case(x))
        })
}

/// Ctrl+Shift+Enter and the menu entry: the shell's runas verb on the one selected program; beeps otherwise.
pub(crate) unsafe fn run_as_admin(app: *mut App) {
    let rows = selected_indices((*app).list);
    let program = matches!(rows[..], [i] if listing(app).and_then(|l| l.items.get(i)).is_some_and(|it| runs_elevated(&it.file_name())));
    if !program {
        let _ = MessageBeep(MB_OK);
        return;
    }
    // A "No" at the consent prompt comes back as an error: nothing to report.
    if let Some(m) = selection_menu(app, &rows) {
        let _ = m.invoke_verb((*app).hwnd, "runas", false);
    }
}

/// Explorer's "Copy as path" text: each path in double quotes, one per line.
/// False for a name that would end the quotes or start a new line when pasted into a terminal; a real file system
/// path has neither, a folder inside an archive can.
fn pastable(path: &str) -> bool {
    !path.chars().any(|c| c == '"' || c.is_control())
}

fn quoted_paths(paths: &[String]) -> String {
    paths.iter().map(|p| format!("\"{p}\"")).collect::<Vec<_>>().join("\r\n")
}

/// Ctrl+Shift+C: the selected rows' paths (the folder's own when nothing is selected) as text on the clipboard.
pub(crate) unsafe fn copy_as_path(app: *mut App) {
    let rows = selected_indices((*app).list);
    let names: Vec<String> = match source(app) {
        Some(Source::Shell(l)) if !rows.is_empty() => rows
            .iter()
            .filter_map(|&i| l.items.get(i))
            .map(|it| it.parsing_name())
            .collect(),
        Some(Source::Search(s)) if !rows.is_empty() => rows
            .iter()
            .filter_map(|&i| s.rows.get(i))
            .map(|r| r.item.parsing_name())
            .collect(),
        Some(src) => vec![src.parsing_name()],
        None => Vec::new(),
    };
    // shortcut: Home's recent files without a path-shaped parsing name are skipped (beep); no core accessor for SIGDN_FILESYSPATH.
    let paths: Vec<String> =
        names.into_iter().filter(|p| ui::is_fs_path(p) && pastable(p)).collect();
    if paths.is_empty() || dragdrop::set_clipboard_text((*app).hwnd, &quoted_paths(&paths)).is_err()
    {
        let _ = MessageBeep(MB_OK);
    }
}

/// Auto Layout is independent of Auto View: fit the columns of the
/// current presentation, not the folder's composition.
pub(crate) unsafe fn fit_columns_available(app: *mut App) -> bool {
    if crate::column_browser::requested(app) {
        return crate::column_browser::auto_layout_available(app);
    }
    let a = &*app;
    a.views.view == views::View::Details
        && a.tabs.get(a.active).is_some_and(|tab| {
            tab.loading.is_none()
                && tab.source.as_ref().is_some_and(|source| source.column_count() > 0)
        })
        && IsWindowVisible(a.list).as_bool()
}

/// Ctrl+Num+: fit the current view's column layout. Finder keeps its route;
/// Details uses the existing Fit All solver and clears manual header widths.
pub(crate) unsafe fn fit_columns(app: *mut App) {
    if crate::column_browser::requested(app) {
        let _ = crate::column_browser::auto_layout(app);
    } else {
        fit(app, None);
    }
}

/// The header menu's "Size column to fit": the column at header position `pos` alone.
pub(crate) unsafe fn fit_column(app: *mut App, pos: Option<usize>) {
    if pos.is_some() {
        fit(app, pos);
    }
}

unsafe fn fit(app: *mut App, only: Option<usize>) {
    let list = (*app).list;
    if crate::column_browser::requested(app)
        || (*app).views.view != views::View::Details
        || !IsWindowVisible(list).as_bool()
    {
        return;
    }
    let Some(identity) = crate::context_menu::TabIdentity::capture(cur(app)) else {
        return;
    };
    if crate::column_layout::apply(app, list, (*app).active, true, only)
        && list == (*app).list
        && identity.matches(cur(app))
        && !crate::column_browser::requested(app)
        && (*app).views.view == views::View::Details
    {
        let _ = KillTimer(Some((*app).hwnd), crate::TIMER_COLUMNS);
        if let Some(pos) = only {
            nav::mark_column_width(app, pos);
            nav::remember_layout(app);
        } else {
            nav::remember_auto_columns(app);
        }
    }
}

/// Esc: a cut shown in this folder stops being a cut. A cut made elsewhere is left alone.
pub(crate) unsafe fn cancel_cut(app: *mut App) {
    // The cached set may be older than the clipboard: never empty something copied elsewhere a moment ago.
    refresh_cut(app);
    let shown =
        listing(app).is_some_and(|l| (0..l.items.len()).any(|i| is_cut(app, (*app).active, i)));
    if shown {
        dragdrop::clear_clipboard((*app).hwnd);
        refresh_cut(app);
    }
}

/// The shell context menu for rows of the active tab: shell items, or search results (from one folder or several).
/// Copy and Cut in a file system folder, without the shell's verb (`dragdrop::to_clipboard`). False when it does not
/// apply or failed: the caller runs the verb instead.
unsafe fn to_clipboard(app: *mut App, rows: &[usize], cut: bool) -> bool {
    let Some(Source::Shell(l)) = source(app) else {
        return false;
    };
    let items: Vec<&ShellItem> = rows.iter().filter_map(|&i| l.items.get(i)).collect();
    !items.is_empty()
        && std::path::Path::new(&l.folder.parsing_name).is_absolute()
        && dragdrop::to_clipboard(&l.folder, &items, (*app).hwnd, cut).is_ok()
}

pub(crate) unsafe fn selection_menu(app: *mut App, rows: &[usize]) -> Option<ContextMenu> {
    match source(app)? {
        Source::Shell(l) => {
            let items: Vec<&ShellItem> = rows.iter().filter_map(|&i| l.items.get(i)).collect();
            if items.is_empty() {
                return None;
            }
            ContextMenu::for_items(&l.folder, &items, (*app).hwnd).ok()
        }
        Source::Search(_) => source::search_menu(app, rows),
        _ => None,
    }
}

/// False when a selected shell item cannot be deleted, such as Home's OneDrive cloud recent files: the shell's
/// delete verb fails on them with 0x80004002. Home reports no SFGAO_CANDELETE even for its local files, which do
/// delete, so a file system item counts as deletable. A file system folder (its parsing name is a path) is not
/// checked: Ctrl+A in a huge folder would ask every item.
pub(crate) unsafe fn can_delete(app: *mut App, rows: &[usize]) -> bool {
    use windows::Win32::System::SystemServices::{SFGAO_CANDELETE, SFGAO_FILESYSTEM};
    let Some(Source::Shell(l)) = source(app) else {
        return true;
    };
    if std::path::Path::new(&l.folder.parsing_name).is_absolute() {
        return true;
    }
    let mask = SFGAO_CANDELETE.0 | SFGAO_FILESYSTEM.0;
    rows.iter()
        .filter_map(|&i| l.items.get(i))
        .all(|it| it.attributes(mask) & mask != 0)
}

/// File system paths of the selected rows, or None when a row is not a plain file or folder: a shell listing of a
/// real directory other than Home (one check, not one per row), or search results with drive or UNC paths.
pub(crate) unsafe fn selected_paths(app: *mut App, rows: &[usize]) -> Option<Vec<String>> {
    let items: Vec<_> = match source(app)? {
        Source::Shell(l)
            if !nav::is_home(l) && std::path::Path::new(&l.folder.parsing_name).is_dir() =>
        {
            rows.iter().filter_map(|&i| l.items.get(i).cloned()).collect()
        }
        Source::Search(s) => {
            rows.iter().filter_map(|&i| s.rows.get(i).map(|r| r.item.clone())).collect()
        }
        _ => return None,
    };
    let paths: Vec<_> =
        items.iter().map(|it| it.parsing_name()).filter(|p| ui::is_fs_path(p)).collect();
    (paths.len() == rows.len() && !paths.is_empty()).then_some(paths)
}

/// On Home, the keys of the selected rows the shell cannot delete (cloud files: shared with the user, recent on another
/// device) and the other `rows`; None elsewhere, or when one of them is a tile (only rows can be taken off Home).
unsafe fn home_cloud(app: *mut App, rows: &[usize]) -> Option<(Vec<String>, Vec<usize>)> {
    let Some(Source::Shell(l)) = source(app) else {
        return None;
    };
    let page = l.home.as_ref().filter(|_| nav::is_home(l))?;
    let (rest, cloud): (Vec<usize>, Vec<usize>) =
        rows.iter().partition(|&&i| can_delete(app, &[i]));
    let keys: Vec<String> = cloud
        .iter()
        .filter_map(|&i| l.items.get(i))
        .map(|it| it.parsing_name())
        .collect();
    let on_page = |k: &String| page.rows.iter().any(|e| e.key.eq_ignore_ascii_case(k));
    (keys.len() == cloud.len() && keys.iter().all(on_page)).then_some((keys, rest))
}

/// Whether Delete acts on `rows`: deletes them, or (Home's cloud files) takes them off Home.
pub(crate) unsafe fn delete_acts(app: *mut App, rows: &[usize]) -> bool {
    can_delete(app, rows) || home_cloud(app, rows).is_some()
}

pub(crate) unsafe fn verb_on_selection(app: *mut App, verb: &str, shift: bool) {
    if let Some(Source::Sftp(_)) = source(app) {
        return crate::sftp_view::verb(app, verb);
    }
    let rows = selected_indices((*app).list);
    if verb == "delete" && !crate::dups::current(app, &rows) {
        message((*app).hwnd, tr("err.dups_stale"));
        return;
    }
    if verb == "delete" && !can_delete(app, &rows) {
        // Home's cloud files cannot be deleted: Delete takes them off Home instead (Ctrl+Z puts them back), and deletes
        // the rest of the selection.
        let Some((keys, rest)) = home_cloud(app, &rows) else {
            let _ = MessageBeep(MB_OK);
            return;
        };
        if !rest.is_empty() {
            verb_on_rows(app, verb, shift, &rest);
        }
        // Not kept selected behind the page by the reload: Copy or Share would act on a row no longer shown.
        for &i in rows.iter().filter(|i| !rest.contains(i)) {
            set_item_state((*app).list, i, LIST_VIEW_ITEM_STATE_FLAGS(0), LVIS_SELECTED);
        }
        home::set_hidden(&keys, true);
        (*app).undo.record(Op::Home { keys, hid: true });
        SetTimer(Some((*app).hwnd), TIMER_REFRESH, 150, None);
        return;
    }
    verb_on_rows(app, verb, shift, &rows);
}

unsafe fn verb_on_rows(app: *mut App, verb: &str, shift: bool, rows: &[usize]) {
    let hwnd = (*app).hwnd;
    // Every delete of the selection (key, menu, command bar, palette) comes here: the reload after it selects the next row.
    let deleting = (verb == "delete").then(|| nav::delete_starts(app, rows));
    let picks = if verb == "delete" {
        source::search_picks(app, rows)
    } else {
        Vec::new()
    };
    // To the Recycle Bin through IFileOperation, so Ctrl+Z can restore it; Shift+Delete, Home and virtual items keep the shell's verb.
    if verb == "delete"
        && !shift
        && let Some(paths) = selected_paths(app, rows)
    {
        let done = undo::recycle(hwnd, &paths, false);
        (*app).undo.record(Op::Recycled(done));
        if let Some(id) = &deleting {
            nav::delete_over(app, id);
        }
        source::prune_search(app, &picks);
        return;
    }
    if matches!(verb, "copy" | "cut") && to_clipboard(app, rows, verb == "cut") {
        return;
    }
    if let Some(menu) = selection_menu(app, rows) {
        let _ = menu.invoke_verb(hwnd, verb, shift);
        // The verb has finished when it returns (invoke_verb runs a delete with CMIC_MASK_NOASYNC); a no-op outside
        // search results.
        if verb == "delete" {
            source::prune_search(app, &picks);
        }
    }
    if let Some(id) = &deleting {
        nav::delete_over(app, id);
    }
}

pub(crate) unsafe fn verb_on_background(app: *mut App, verb: &str) {
    // SFTP owns its Paste (an upload); Verify copies is for file system folders only.
    if let Some(Source::Sftp(_)) = source(app) {
        return crate::sftp_view::verb(app, verb);
    }
    if verb == "paste" && crate::verify::paste(app) {
        return;
    }
    let hwnd = (*app).hwnd;
    let (menu, pairs) = {
        let Some(l) = listing(app) else { return };
        // Read before the shell runs it: only destination names free now.
        let pairs = if verb == "paste" {
            let Some(paths) = dragdrop::clipboard_paths_for_paste() else {
                return message(hwnd, tr("err.clipboard_busy"));
            };
            plan_transfer(&paths, &l.folder.parsing_name)
        } else {
            Vec::new()
        };
        let builtin = (verb == "paste"
            && std::path::Path::new(&l.folder.parsing_name).is_absolute())
        .then(|| ContextMenu::builtin(&l.folder, &[], hwnd));
        (
            builtin.unwrap_or_else(|| ContextMenu::for_background(&l.folder, hwnd)),
            pairs,
        )
    };
    if let Ok(menu) = menu
        && menu.invoke_verb(hwnd, verb, false).is_ok()
    {
        (*app).undo.record(Op::Transfer(pairs));
    }
}

/// Paste shortcut: the shell makes and names (localized, numbered) a .lnk per clipboard item in this folder; in a
/// file system folder the new ones are found by difference and recorded for Ctrl+Z. Beeps when nothing was pasted.
pub(crate) unsafe fn paste_shortcut(app: *mut App) {
    let made = {
        let Some(l) = listing(app) else { return };
        let dir = std::path::Path::new(&l.folder.parsing_name)
            .is_absolute()
            .then(|| l.folder.parsing_name.clone());
        let before = dir.as_deref().map(shortcut_names);
        dragdrop::paste_link(&l.folder, (*app).hwnd)
            .map(|()| dir.zip(before).map(|(d, b)| new_shortcuts(&d, &b)))
    };
    match made {
        Ok(Some(made)) => (*app).undo.record(Op::created(made)),
        Ok(None) => {}
        Err(_) => {
            let _ = MessageBeep(MB_OK);
        }
    }
}

/// Ctrl+Z / Ctrl+Y: reverses the newest entry of the log; in the address bar and the search box Ctrl+Z undoes
/// their typing instead (the accelerator table reaches them).
pub(crate) unsafe fn undo_step(app: *mut App, redo: bool) {
    let focus = GetFocus();
    if focus == (*app).addr || focus == (*app).search {
        if !redo {
            SendMessageW(focus, WM_UNDO, None, None);
        }
        return;
    }
    // A copy to the other pane records its entry when it ends: nothing is reversed meanwhile.
    let Some(entry) = (!crate::dual::syncing()).then(|| (*app).undo.take(redo)).flatten() else {
        let _ = MessageBeep(MB_OK);
        return;
    };
    // Tags and notes touch no file: put back here, where the store is.
    if let [Op::Tags(saved)] = entry.as_slice() {
        let done = crate::tags::put_back(app, saved);
        (*app).undo.put(redo, done);
        return;
    }
    // The shell's progress UI pumps messages: no borrow of the log is held across it.
    let r = undo::reverse_all((*app).hwnd, entry);
    crate::tags::moved(app, &crate::tags::moves_of(&r.done));
    // Home's hidden rows are ours to change: the reversal only says which way.
    for op in &r.done {
        if let Op::Home { keys, hid } = op {
            home::set_hidden(keys, *hid);
        }
    }
    let any = !r.done.is_empty();
    // What the shell did not reach (it cancels the items after one it refused) stays for the next Ctrl+Z.
    (*app).undo.finish(redo, r);
    if any {
        SetTimer(Some((*app).hwnd), TIMER_REFRESH, 150, None);
    } else {
        let _ = MessageBeep(MB_OK);
    }
}

/// F2: edits the focused item's name in place (in the list, or on the Home page when it shows).
pub(crate) unsafe fn begin_rename(app: *mut App) {
    let list = (*app).list;
    let i = SendMessageW(
        list,
        LVM_GETNEXTITEM,
        Some(WPARAM(usize::MAX)),
        Some(LPARAM(LVNI_FOCUSED as isize)),
    )
    .0;
    if i >= 0 && matches!(source(app), Some(Source::Archive(_))) {
        // unrar only reads archives and filebox never rewrites them; say so instead of doing nothing.
        let t = HSTRING::from(tr("err.archive_readonly"));
        MessageBoxW(
            Some((*app).hwnd),
            PCWSTR(t.as_ptr()),
            fm_core::PRODUCT_NAME_W,
            crate::rtl::message_box() | MB_OK | MB_ICONINFORMATION,
        );
        return;
    }
    if i >= 0 && matches!(source(app), Some(Source::Sftp(_))) {
        message((*app).hwnd, tr("err.rename_identity"));
        return;
    }
    if i < 0 || !matches!(source(app), Some(Source::Shell(_) | Source::Search(_))) {
        return;
    }
    if IsWindowVisible((*app).home).as_bool() {
        home::begin_rename((*app).home, i as usize);
    } else {
        // Capture the row before setting focus: the focus call may pump.
        let Some(intent) = RenameIntent::capture(app, Some(i as usize), true) else {
            return;
        };
        let _ = SetFocus(Some(list));
        // The synchronous notification consumes the one-shot intent;
        // failure to open must leave no grant for a delayed mouse click.
        if !intent.allows(app, list, i as usize) {
            return;
        }
        (*app).rename_intent = Some(intent);
        SendMessageW(list, LVM_EDITLABELW, Some(WPARAM(i as usize)), None);
        (*app).rename_intent = None;
    }
}

/// Ctrl+I: flips every row's selection.
pub(crate) unsafe fn invert_selection(app: *mut App) {
    let list = (*app).list;
    if IsWindowVisible((*app).home).as_bool() {
        return;
    }
    // Select all in one message, then clear the old selection: messages per selected row, not per row (100k rows).
    let was = selected_indices(list);
    SendMessageW(list, WM_SETREDRAW, Some(WPARAM(0)), None);
    set_item_state(list, usize::MAX, LVIS_SELECTED, LVIS_SELECTED);
    for i in was {
        set_item_state(list, i, LIST_VIEW_ITEM_STATE_FLAGS(0), LVIS_SELECTED);
    }
    SendMessageW(list, WM_SETREDRAW, Some(WPARAM(1)), None);
    let _ = InvalidateRect(Some(list), None, true);
}

/// More > Select all / Select none: every row of the list selected, or none.
pub(crate) unsafe fn select_all(app: *mut App, on: bool) {
    if !IsWindowVisible((*app).home).as_bool() {
        set_item_state(
            (*app).list,
            usize::MAX,
            LIST_VIEW_ITEM_STATE_FLAGS(if on { LVIS_SELECTED.0 } else { 0 }),
            LVIS_SELECTED,
        );
    }
}

/// Row `i` of the list when it can be renamed: shell items and search results.
unsafe fn editable_item(app: *mut App, i: usize) -> Option<ShellItem> {
    match source(app) {
        Some(Source::Shell(l)) => l.items.get(i).cloned(),
        Some(Source::Search(_)) => source::search_item(app, i),
        _ => None,
    }
}

/// Authorization belongs to one active list and unchanged tab generation.
pub(crate) struct RenameIntent {
    list: HWND,
    tab: crate::context_menu::TabIdentity,
    row: Option<(usize, crate::context_menu::RowIdentity)>,
    many: bool,
}

impl RenameIntent {
    unsafe fn capture(app: *mut App, row: Option<usize>, many: bool) -> Option<Self> {
        let row = match row {
            Some(i) => Some((i, crate::context_menu::row(source(app)?, i)?)),
            None => None,
        };
        Some(Self {
            list: (*app).list,
            tab: crate::context_menu::TabIdentity::capture(cur(app))?,
            row,
            many,
        })
    }

    unsafe fn allows(&self, app: *mut App, list: HWND, row: usize) -> bool {
        self.list == list
            && list == (*app).list
            && self.tab.matches(cur(app))
            && self.row.as_ref().is_none_or(|(wanted, identity)| {
                *wanted == row
                    && source(app).and_then(|s| crate::context_menu::row(s, row)).as_ref()
                        == Some(identity)
            })
    }
}

/// Authorize the native Tab/Shift+Tab chain during this edit's keyboard dispatch, never a later mouse event.
pub(crate) unsafe fn arm_rename_chain(app: *mut App, msg: &MSG) -> bool {
    if !matches!(msg.message, WM_KEYDOWN | WM_CHAR) || msg.wParam.0 != VK_TAB.0 as usize {
        return false;
    }
    let list = (*app).list;
    let edit = HWND(SendMessageW(list, LVM_GETEDITCONTROL, None, None).0 as *mut c_void);
    if edit.is_invalid() || edit != msg.hwnd {
        return false;
    }
    if !(*app)
        .renaming
        .as_ref()
        .is_some_and(|r| r.list == list && r.tab.matches(cur(app)))
    {
        return false;
    }
    (*app).rename_intent = RenameIntent::capture(app, None, false);
    (*app).rename_intent.is_some()
}

/// The label edit in progress.
pub(crate) struct Renaming {
    list: HWND,
    tab: crate::context_menu::TabIdentity,
    identity: crate::context_menu::RowIdentity,
    other_rows: Vec<(usize, crate::context_menu::RowIdentity)>,
    /// The path and stable identity of the item this editor opened on.
    proof: undo::RenameTarget,
    /// The other selected paths, in list order, when several were selected (empty for a single rename): they take
    /// the same name, numbered.
    others: Vec<undo::RenameTarget>,
    /// The extension the edit text showed (empty for a folder or a hidden extension).
    pub ext: String,
}

impl Renaming {
    pub(crate) fn path(&self) -> &str {
        self.proof.path()
    }
}

/// The stem a several-items rename numbers: `typed` without the edited item's own extension when the text still ends
/// with it (case aside), else all of it.
pub(crate) fn typed_stem<'a>(typed: &'a str, ext: &str) -> &'a str {
    let at = typed.len().saturating_sub(ext.len());
    match typed.get(at..) {
        Some(tail) if !ext.is_empty() && at > 0 && tail.to_lowercase() == ext.to_lowercase() => {
            &typed[..at]
        }
        _ => typed,
    }
}

unsafe fn on_end_edit(app: *mut App, list: HWND, item: &LVITEMW) {
    let Some(opened) = (*app).renaming.take() else {
        return;
    };
    if item.pszText.is_null()
        || item.iItem < 0
        || opened.list != list
        || list != (*app).list
        || !opened.tab.matches(cur(app))
    {
        return;
    }
    let Some(src) = source(app) else { return };
    let matches = |i| crate::context_menu::row(src, i).as_ref() == Some(&opened.identity);
    let index = item.iItem as usize;
    let row = if matches(index) {
        Some(index)
    } else {
        (0..src.len()).find(|&i| matches(i))
    };
    let Some(i) = row else { return };
    // A bulk rename never acts on a replacement row from a changed selection.
    if !opened
        .other_rows
        .iter()
        .all(|(r, id)| crate::context_menu::row(src, *r).as_ref() == Some(id))
    {
        return;
    }
    let typed = item.pszText.to_string().unwrap_or_default();
    if opened.others.is_empty() {
        rename_item(app, i, &typed, true, &opened.proof);
    } else {
        rename_many(app, i, &typed, &opened);
    }
}

/// The row now holding the item a label edit was opened on (`opened`, a parsing name): `index` when it still does,
/// else wherever that item is among the `n` rows, None when it is gone.
pub(crate) fn edit_row(
    opened: &str,
    index: usize,
    n: usize,
    name: impl Fn(usize) -> Option<String>,
) -> Option<usize> {
    // Nothing remembered: an item without a parsing name would match it, and the commit would rename that item.
    if opened.is_empty() {
        return None;
    }
    if name(index).as_deref() == Some(opened) {
        return Some(index);
    }
    (0..n).find(|&i| name(i).as_deref() == Some(opened))
}

/// Renames a listing item only on the proof captured when its editor
/// opened. A reloaded row with the same path is not the selected object.
pub(crate) unsafe fn rename_item(
    app: *mut App,
    index: usize,
    name: &str,
    cell: bool,
    proof: &undo::RenameTarget,
) {
    let Some(context) = crate::context_menu::TabIdentity::capture(cur(app)) else {
        return;
    };
    let Some(mut target) = editable_item(app, index) else {
        return;
    };
    let (shown, suffix) = if cell {
        source::name_cell(&target)
    } else {
        (target.display_name(), None)
    };
    if name.is_empty() || name == shown {
        return;
    }
    if !context.matches(cur(app)) {
        return;
    }
    let done = match suffix {
        Some(ext) => target.rename(proof, &format!("{name}{ext}"), true),
        None => target.rename(proof, name, false),
    };
    match done {
        Ok(op @ Op::Rename { .. }) => {
            if let Op::Rename { from, to, id } = &op {
                crate::tags::moved(app, &[(from.clone(), to.clone())]);
                let current = target.parsing_name() == *to && undo::id_of(to) == Some(*id);
                if context.matches(cur(app)) && (!current || !write_back(app, from, index, target))
                {
                    SetTimer(Some((*app).hwnd), TIMER_REFRESH, 150, None);
                }
            }
            (*app).undo.record(op);
        }
        Ok(_) => unreachable!("rename engine returned a non-rename operation"),
        Err(e) => message((*app).hwnd, &e.message()),
    }
}

/// Puts the renamed `target` back in the row that held `before` (a parsing name; `index` is where it was).
unsafe fn write_back(app: *mut App, before: &str, index: usize, target: ShellItem) -> bool {
    let Some(context) = crate::context_menu::TabIdentity::capture(cur(app)) else {
        return false;
    };
    let candidate = |i| {
        let src = source(app)?;
        let id = crate::context_menu::row(src, i)?;
        let item = match src {
            Source::Search(s) => s.rows.get(i)?.item.clone(),
            Source::Shell(l) => l.items.get(i)?.clone(),
            _ => return None,
        };
        Some((id, item))
    };
    let initial = candidate(index);
    // Most rows keep their original hint, including bulk rename. If a
    // notification moved the row, search immutable item copies instead of
    // asking the shell for names with a mutable live listing borrowed.
    let found = if initial.as_ref().is_some_and(|(_, item)| item.parsing_name() == before) {
        initial.map(|(id, _)| (index, id))
    } else {
        let items: Vec<_> = match source(app) {
            Some(Source::Shell(l)) => l.items.clone(),
            Some(Source::Search(s)) => s.rows.iter().map(|r| r.item.clone()).collect(),
            _ => Vec::new(),
        };
        let identities: Vec<_> = (0..items.len())
            .map(|i| source(app).and_then(|src| crate::context_menu::row(src, i)))
            .collect();
        edit_row(before, index, items.len(), |i| {
            items.get(i).map(|it| it.parsing_name())
        })
        .and_then(|i| identities.into_iter().nth(i).flatten().map(|id| (i, id)))
    };
    let Some((row, identity)) = found else {
        return false;
    };
    let renamed_name = target.file_name();
    let cell_name = source::name_cell(&target).0;
    if !context.matches(cur(app))
        || source(app).and_then(|src| crate::context_menu::row(src, row)).as_ref()
            != Some(&identity)
    {
        return false;
    }
    crate::column_layout::invalidate((*app).list);
    if let Some(Source::Search(s)) = &mut cur(app).source {
        let r = &mut s.rows[row];
        r.name = cell_name;
        r.item = target;
        s.icons[row] = ICON_UNKNOWN;
        SendMessageW(
            (*app).list,
            LVM_REDRAWITEMS,
            Some(WPARAM(row)),
            Some(LPARAM(row as isize)),
        );
        return true;
    }
    if let Some(Source::Shell(l)) = &mut cur(app).source {
        if let Some(cell) = l.cells.get_mut(row) {
            cell.take();
        }
        l.replace_item(row, target, &renamed_name);
        SetTimer(Some((*app).hwnd), TIMER_REFRESH, 150, None);
        return true;
    }
    false
}

/// A label edit committed on one of several selected items: all of them take `typed` as a stem, numbered, each
/// keeping its own extension, in one undo entry.
unsafe fn rename_many(app: *mut App, index: usize, typed: &str, r: &Renaming) {
    let Some(edited) = editable_item(app, index) else {
        return;
    };
    if typed.trim().is_empty() || typed == source::name_cell(&edited).0 {
        return;
    }
    let proofs: Vec<_> = std::iter::once(&r.proof).chain(&r.others).collect();
    let items: Vec<(String, bool)> = proofs
        .iter()
        .map(|p| (p.path().to_owned(), std::path::Path::new(p.path()).is_dir()))
        .collect();
    let taken = |dir: &str| -> std::collections::HashSet<String> {
        std::fs::read_dir(dir)
            .map(|rd| {
                rd.filter_map(|e| e.ok())
                    .map(|e| e.file_name().to_string_lossy().to_lowercase())
                    .collect()
            })
            .unwrap_or_default()
    };
    let names = undo::rename_names(&items, typed_stem(typed, &r.ext), taken);
    if !names.iter().all(|n| fm_core::item::is_file_name(n)) {
        return rename_item(app, index, typed, true, &r.proof);
    }
    let plan: Vec<_> = proofs
        .into_iter()
        .zip(names)
        .filter(|(p, n)| {
            std::path::Path::new(p.path())
                .file_name()
                .is_none_or(|f| f.to_string_lossy() != n.as_str())
        })
        .map(|(p, n)| (p.clone(), n))
        .collect();
    if !r.tab.matches(cur(app)) {
        return;
    }
    let out = undo::rename_batch((*app).hwnd, &plan, false);
    let done = out.done.len();
    renamed(app, &r.tab, out, done, plan.len());
}

/// After a batch of renames, `done` of `count` finished: one undo entry, each row shows its item's new name, and why it
/// stopped, if it did.
unsafe fn renamed(
    app: *mut App,
    context: &crate::context_menu::TabIdentity,
    out: undo::Renamed,
    done: usize,
    count: usize,
) {
    crate::tags::moved(app, &crate::tags::moves_of(&out.ops));
    (*app).undo.record_all(out.ops);
    if context.matches(cur(app)) {
        let mut stale = false;
        let items: Vec<_> = match source(app) {
            Some(Source::Shell(l)) => l.items.clone(),
            Some(Source::Search(s)) => s.rows.iter().map(|r| r.item.clone()).collect(),
            _ => Vec::new(),
        };
        let hints: std::collections::HashMap<_, _> =
            items.iter().enumerate().map(|(i, it)| (it.parsing_name(), i)).collect();
        let mut folders = undo::Folders::new();
        for (from, to) in &out.done {
            if !context.matches(cur(app)) {
                break;
            }
            if let Some(item) = undo::item_in(&mut folders, to)
                && context.matches(cur(app))
            {
                stale |= !write_back(
                    app,
                    from,
                    hints.get(from).copied().unwrap_or(usize::MAX),
                    item,
                );
            } else {
                stale = true;
            }
        }
        if stale && context.matches(cur(app)) {
            SetTimer(Some((*app).hwnd), TIMER_REFRESH, 150, None);
        }
    }
    if let Some(e) = &out.why {
        let (done, count) = (done.to_string(), count.to_string());
        message(
            (*app).hwnd,
            &trf(
                "err.rename_many",
                &[("done", &done), ("count", &count), ("error", &e.message())],
            ),
        );
    }
}

/// The items "Rename several" works on (path, is a folder), in list order: two or more selected files and folders on
/// disk, in a folder or search results; None elsewhere (Home, an archive, the Recycle Bin, a virtual folder).
pub(crate) unsafe fn several_to_rename(app: *mut App) -> Option<Vec<(String, bool)>> {
    let rows = selected_indices((*app).list);
    if rows.len() < 2 || cur(app).loading.is_some() {
        return None;
    }
    let selected: Vec<_> = match source(app)? {
        Source::Shell(l) if !nav::is_home(l) => rows
            .iter()
            .filter_map(|&i| l.items.get(i).map(|it| (it.clone(), None)))
            .collect(),
        Source::Search(s) => rows
            .iter()
            .filter_map(|&i| s.rows.get(i).map(|r| (r.item.clone(), Some(r.is_folder))))
            .collect(),
        _ => return None,
    };
    let items: Vec<_> = selected
        .into_iter()
        .map(|(it, folder)| (it.parsing_name(), folder.unwrap_or_else(|| it.is_folder())))
        .collect();
    // No disk access: this runs as a menu opens, and a selection on a share would stall it.
    let on_disk = |p: &str| ui::is_fs_path(p) && !fm_core::menu::in_recycle_bin(p);
    (items.len() == rows.len() && items.iter().all(|(p, _)| on_disk(p))).then_some(items)
}

/// Shift+F2 and the menus' "Rename several...": the dialog for the selection, then its renames as one undo entry, the
/// renamed items selected. Beeps where it does not apply.
pub(crate) unsafe fn rename_several(app: *mut App) {
    let Some(context) = crate::context_menu::TabIdentity::capture(cur(app)) else {
        return;
    };
    let rows = selected_indices((*app).list);
    let Some(identities): Option<Vec<_>> = source(app)
        .and_then(|src| rows.iter().map(|&i| crate::context_menu::row(src, i)).collect())
    else {
        return;
    };
    let Some(items) = several_to_rename(app) else {
        let _ = MessageBeep(MB_OK);
        return;
    };
    // Name reads and selection notifications can re-enter; authorize the
    // exact rows that opened this command, not the current selection later.
    if !context.matches(cur(app))
        || selected_indices((*app).list) != rows
        || !rows.iter().zip(&identities).all(|(&i, id)| {
            source(app).and_then(|src| crate::context_menu::row(src, i)).as_ref() == Some(id)
        })
    {
        return;
    }
    let proofs = match undo::RenameTarget::capture_many(items.iter().map(|(p, _)| p.as_str())) {
        Ok(proofs) => proofs,
        Err(e) => return message((*app).hwnd, &e.message()),
    };
    if !context.matches(cur(app)) {
        return;
    }
    let theme = (*app).theme.clone();
    let Some(plan) = crate::rename_dialog::run((*app).hwnd, &theme, &items) else {
        return;
    };
    if !context.matches(cur(app)) {
        return;
    }
    let by_path: std::collections::HashMap<_, _> = proofs.iter().map(|p| (p.path(), p)).collect();
    let Some(verified): Option<Vec<_>> = plan
        .iter()
        .map(|(path, name)| Some(((*by_path.get(path.as_str())?).clone(), name.clone())))
        .collect()
    else {
        return message((*app).hwnd, tr("err.rename_identity"));
    };
    let out = undo::rename_steps((*app).hwnd, &verified, false);
    let leaf = |p: &str| fm_core::rename::split_path(p).0.to_string();
    let wanted: std::collections::HashMap<_, _> =
        plan.iter().map(|(path, name)| (path.as_str(), name.as_str())).collect();
    let (mut done, mut moved, mut stuck) = (0, 0, 0);
    for (f, to) in &out.done {
        match leaf(to) {
            l if wanted.get(f.as_str()).is_some_and(|&n| n == l) => done += 1,
            l if l.starts_with(fm_core::rename::TEMP_PREFIX) => stuck += 1,
            _ => moved += 1,
        }
    }
    // A reload selects the renamed items; search results are updated in place and do not reload.
    if context.matches(cur(app)) && matches!(source(app), Some(Source::Shell(_))) {
        cur(app).select_after = out.done.iter().map(|(_, to)| to.clone()).collect();
    }
    renamed(app, &context, out, done, plan.len());
    if stuck > 0 {
        message(
            (*app).hwnd,
            &trf("err.rename_several_stuck", &[("count", &stuck)]),
        );
    } else if moved > 0 {
        message(
            (*app).hwnd,
            &trf("err.rename_several_moved", &[("count", &moved)]),
        );
    }
}

#[path = "row_render_details.rs"]
mod row_render_details;
#[path = "row_render_icons.rs"]
mod row_render_icons;

#[derive(Clone, Copy)]
struct RowVisual {
    row: usize,
    rect: RECT,
    fill: u32,
    selected: bool,
    checked: bool,
    color_label: Option<fm_core::tags::ColorLabel>,
    hot: bool,
    dim: bool,
    focus: bool,
    /// Logical keyboard target, independent of whether a focus ring is visible.
    focused: bool,
    ring: bool,
    dpi: i32,
    name_gap: i32,
}

/// Informational comparison tint must not compete with an interaction cue.
fn row_tint_allowed(selected: bool, hot: bool, focus: bool, ring: bool) -> bool {
    !(selected || hot || focus || ring)
}

/// Called only after the complete custom item geometry has been validated.
unsafe fn paint_row_background(dc: HDC, t: &Theme, visual: &RowVisual) {
    theme::paint_row_fill(
        dc,
        &visual.rect,
        t,
        t.surface,
        visual.fill,
        visual.selected,
        visual.hot,
        visual.dpi as u32,
    );
    if visual.focus {
        // Contrast themes retain the native system focus cue.
        let _ = windows::Win32::Graphics::Gdi::DrawFocusRect(dc, &visual.rect);
    } else if visual.ring {
        theme::focus_ring(dc, &visual.rect, t, visual.fill, 0, visual.dpi as u32);
    }
}

fn row_ink(t: &Theme, visual: &RowVisual, sub: usize) -> u32 {
    let ink = if visual.dim || (sub > 0 && !visual.selected) {
        t.secondary_text
    } else {
        t.text
    };
    if visual.selected {
        theme::on_selection(t, ink)
    } else {
        ink
    }
}

/// Existing icon providers already bake Shell overlays, cloud badges and
/// thumbnails into the list images. Resolve the index before touching the DC:
/// a provider can pump messages, so the item renderer must revalidate afterward.
struct RowImage {
    list: HIMAGELIST,
    index: i32,
    width: i32,
    height: i32,
}

unsafe fn prepare_row_icon(app: *mut App, p: &mut dual::PaneRef, row: usize) -> Option<RowImage> {
    let large = p.views.view.px() > 0;
    let index = if large {
        views::image(app, p, row)
    } else {
        let icon = source::small_icon(app, p, row);
        views::tall_icon(app, p, icon)
    };
    if index < 0 {
        return None;
    }
    let list = HIMAGELIST(
        SendMessageW(
            p.list,
            LVM_GETIMAGELIST,
            Some(WPARAM(if large {
                LVSIL_NORMAL as usize
            } else {
                LVSIL_SMALL as usize
            })),
            None,
        )
        .0,
    );
    if list.is_invalid() {
        return None;
    }
    let (mut width, mut height) = (0, 0);
    if !ImageList_GetIconSize(list, Some(&mut width), Some(&mut height)).as_bool() {
        return None;
    }
    Some(RowImage {
        list,
        index,
        width,
        height,
    })
}

unsafe fn draw_row_icon(dc: HDC, image: &RowImage, rect: RECT, dim: bool) {
    let x = crate::layout::image_origin(rect.left, rect.right - rect.left, image.width);
    let y = crate::layout::image_origin(rect.top, rect.bottom - rect.top, image.height);
    let style = ILD_TRANSPARENT
        | if dim {
            ILD_BLEND50
        } else {
            IMAGE_LIST_DRAW_STYLE(0)
        };
    let _ = ImageList_Draw(image.list, image.index, dc, x, y, style);
}

/// A semantic label is a small overlay inside the existing icon image:
/// it never changes the center, hit rectangle, text gap or selection fill.
fn color_badge_rect(
    rect: RECT,
    width: i32,
    height: i32,
    dpi: i32,
) -> Option<crate::layout::ColorMarker> {
    crate::layout::ColorMarker::badge(
        crate::layout::Rect::from_edges(rect.left, rect.top, rect.right, rect.bottom),
        (width, height),
        dpi.max(0) as u32,
    )
}

unsafe fn draw_color_badge(
    dc: HDC,
    image: &RowImage,
    rect: RECT,
    visual: &RowVisual,
    theme: &Theme,
) {
    let Some(label) = visual.color_label else {
        return;
    };
    let Some(r) = color_badge_rect(rect, image.width, image.height, visual.dpi) else {
        return;
    };
    crate::tags::draw_color_dot(dc, r, label, theme, visual.fill, row_ink(theme, visual, 0));
}

/// The graphics-only projection of real LVIS_SELECTED; the checkbox module
/// alone owns its state image list, and the native control owns selection.
unsafe fn draw_row_check(list: HWND, dc: HDC, slot_rect: RECT, checked: bool) {
    if !checked {
        return;
    }
    let Some(il) = ui::file_check_images(list) else {
        return;
    };
    let (mut w, mut h) = (0, 0);
    if !ImageList_GetIconSize(il, Some(&mut w), Some(&mut h)).as_bool() {
        return;
    }
    let x = slot_rect.left + (slot_rect.right - slot_rect.left - w) / 2;
    let y = slot_rect.top + (slot_rect.bottom - slot_rect.top - h) / 2;
    let _ = ImageList_Draw(il, 1, dc, x, y, ILD_TRANSPARENT);
}

/// File names preserve the single-click underline policy when painted by
/// Filebox. Cache one derived font, not an allocation per visible row.
unsafe fn row_name_font(app: *mut App, base: HFONT, hot: bool) -> HFONT {
    if !(*app).profile.single_click || (!hot && (*app).profile.underline_titles != "always") {
        return base;
    }
    let (old_base, old) = UNDERLINE_FONT.get();
    if old_base == base.0 as isize && old != 0 {
        return HFONT(old as *mut c_void);
    }
    let mut lf = windows::Win32::Graphics::Gdi::LOGFONTW::default();
    if windows::Win32::Graphics::Gdi::GetObjectW(
        base.into(),
        size_of::<windows::Win32::Graphics::Gdi::LOGFONTW>() as i32,
        Some(&mut lf as *mut _ as *mut c_void),
    ) == 0
    {
        return base;
    }
    lf.lfUnderline = 1;
    let made = windows::Win32::Graphics::Gdi::CreateFontIndirectW(&lf);
    if made.is_invalid() {
        return base;
    }
    if old != 0 {
        let _ = DeleteObject(HFONT(old as *mut c_void).into());
    }
    UNDERLINE_FONT.set((base.0 as isize, made.0 as isize));
    made
}

/// A successful full owner draw suppresses native content and highlight.
/// Failed preflight issues no custom paint and falls back to one native layer.
fn owner_draw_result(drawn: bool) -> u32 {
    if drawn {
        CDRF_SKIPDEFAULT
    } else {
        CDRF_DODEFAULT
    }
}

/// The native control retains layout, selection and hit testing; Filebox
/// projects measured icon and label slots with one painter. Only failed
/// geometry preflight leaves native painting in charge.
unsafe fn draw_item(app: *mut App, p: &mut dual::PaneRef, cd: &mut NMLVCUSTOMDRAW) -> u32 {
    // A group's stages carry its id in dwItemSpec, not a row.
    if cd.dwItemType == LVCDI_GROUP {
        return if cd.nmcd.dwDrawStage == CDDS_PREPAINT {
            draw_group(app, p, cd)
        } else {
            CDRF_DODEFAULT
        };
    }
    match cd.nmcd.dwDrawStage {
        CDDS_PREPAINT => {
            // The Explorer style draws faint vertical lines between details columns (LVP_COLUMNDETAIL) before the
            // items; painting the whole client over them leaves a clean card.
            let b = CreateSolidBrush(COLORREF((*app).theme.surface));
            FillRect(cd.nmcd.hdc, &cd.nmcd.rc, b);
            let _ = DeleteObject(b.into());
            if p.view.skeleton {
                draw_skeleton(app, p.list, cd.nmcd.hdc);
            }
            CDRF_NOTIFYITEMDRAW | CDRF_NOTIFYPOSTPAINT
        }
        CDDS_POSTPAINT => {
            let list = p.list;
            theme::paint_card_corners(list, list, cd.nmcd.hdc, (*app).theme.background);
            CDRF_DODEFAULT
        }
        CDDS_ITEMPREPAINT => {
            let i = cd.nmcd.dwItemSpec;
            let Ok(color_label) = crate::tags::row_color(app, p, i) else {
                return CDRF_DODEFAULT; // a Shell callback changed the row while resolving its color
            };
            let (list, t) = (p.list, &(*app).theme);
            let state = SendMessageW(
                list,
                LVM_GETITEMSTATE,
                Some(WPARAM(i)),
                Some(LPARAM((LVIS_SELECTED.0 | LVIS_FOCUSED.0) as isize)),
            )
            .0 as u32;
            // The folder a drag would drop into looks selected, as in Explorer (the hover is too faint in dark themes).
            let checked = state & LVIS_SELECTED.0 != 0;
            let selected = checked || p.view.drop_row == Some(i);
            // The pointer-owned hit test is authoritative. Native CDIS_HOT
            // may survive a scroll/reload; below it is only a reason to
            // suppress a stale native highlight, not a new hover state.
            let hot = ROW_HOT.get() == Some((list.0 as isize, i));
            let focused = state & LVIS_FOCUSED.0 != 0 && GetFocus() == list;
            let focus_cues = focused
                && SendMessageW(list, WM_QUERYUISTATE, None, None).0 as u32 & UISF_HIDEFOCUS == 0;
            let focus = t.contrast.is_some() && focus_cues;
            let ring = crate::presentation::state::ring_visible(
                focus_cues,
                selected,
                KEYBOARD_FOCUS.load(std::sync::atomic::Ordering::Relaxed),
                t.contrast.is_some(),
            );
            // Comparison tint is subordinate to every visible interaction cue.
            let tint = if row_tint_allowed(selected, hot, focus, ring) {
                crate::compare_view::tint(app, p, i)
            } else {
                None
            };
            let fill = theme::row_fill(t, t.surface, selected, hot, tint);
            let dim = is_cut(app, p.tab, i);
            p.view.dim_row = dim.then_some(i);
            {
                // nmcd.rc is the item's rect; asking the list for it here (LVM_GETITEMRECT) stops it drawing the item.
                let r = cd.nmcd.rc;
                let mut client = RECT::default();
                let _ = GetClientRect(list, &mut client);
                let dpi = GetDpiForWindow(list) as i32;
                // A details row spans the visible width, whatever the columns add up to.
                let details = p.views.view == views::View::Details;
                // Tiles later replace this initial visual with the same
                // measured plan used by their checkbox and label layout.
                let tiles = matches!(p.views.view, views::View::Tiles | views::View::Content);
                let (left, right) = if details {
                    // Fill stops at the columns' edge, not the client edge:
                    // empty space right of the last column stays unfilled.
                    (client.left, r.right.min(client.right))
                } else {
                    (r.left, r.right)
                };
                // Clamp to the client area: a details row's rect can run past
                // the visible width, and the ring must not follow it out.
                let highlight =
                    ui::row_highlight_rect(RECT { left, right, ..r }, client, dpi as u32, tiles);
                let visual = RowVisual {
                    row: i,
                    rect: highlight,
                    fill,
                    selected,
                    checked,
                    color_label,
                    hot,
                    dim,
                    focus,
                    focused,
                    ring,
                    dpi,
                    name_gap: name_gap_px(app, p.tab, dpi as u32),
                };
                // Never draw a manual fill and then let Explorer draw its own.
                // Renderers validate the native item geometry before touching the DC.
                SEL_ROW.set(None);
                let drawn = if details {
                    row_render_details::draw(app, p, cd, &visual)
                } else {
                    row_render_icons::draw(app, p, cd, &visual)
                };
                if drawn || !tiles {
                    return owner_draw_result(drawn);
                }
            }
            // Tile geometry failure keeps the native layer and its gauge
            // postpaint rather than mixing partially drawn content.
            SEL_ROW.set(selected.then_some((list.0 as isize, i)));
            let ink = if dim { t.secondary_text } else { t.text };
            cd.clrText = COLORREF(if selected {
                theme::on_selection(t, ink)
            } else {
                ink
            });
            cd.clrTextBk = COLORREF(CLR_NONE as u32);
            // A drive of This PC in Tiles gets its free-space bar once the item is drawn.
            CDRF_NEWFONT
                | CDRF_NOTIFYSUBITEMDRAW
                | if crate::places::has_bar(app, p, i) {
                    CDRF_NOTIFYPOSTPAINT
                } else {
                    0
                }
        }
        CDDS_ITEMPOSTPAINT => {
            crate::places::draw_bar(app, p, cd);
            CDRF_DODEFAULT
        }
        // Single-click underlining applies to item names only, as in Explorer: other columns get the plain font.
        s if s.0 == CDDS_ITEMPREPAINT.0 | CDDS_SUBITEM.0 => {
            if crate::places::is_bar_line(app, p, cd.nmcd.dwItemSpec, cd.iSubItem as usize) {
                return CDRF_SKIPDEFAULT;
            }
            cd.nmcd.uItemState.0 &= !(CDIS_SELECTED.0 | CDIS_HOT.0 | CDIS_FOCUS.0);
            let t = &(*app).theme;
            // The row's selection, as its item stage found it (no query per cell).
            let selected = SEL_ROW.get() == Some((p.list.0 as isize, cd.nmcd.dwItemSpec));
            // Names in the text colour, other columns in the secondary one, a selected row's all in the text colour.
            let ink =
                if p.view.dim_row == Some(cd.nmcd.dwItemSpec) || (cd.iSubItem > 0 && !selected) {
                    t.secondary_text
                } else {
                    t.text
                };
            cd.clrText = COLORREF(if selected {
                theme::on_selection(t, ink)
            } else {
                ink
            });
            cd.clrTextBk = COLORREF(CLR_NONE as u32);
            if cd.iSubItem > 0 {
                let font = SendMessageW(p.list, WM_GETFONT, None, None).0;
                windows::Win32::Graphics::Gdi::SelectObject(
                    cd.nmcd.hdc,
                    windows::Win32::Graphics::Gdi::HGDIOBJ(font as *mut c_void),
                );
            }
            // A search's Folder column keeps the end of the path that tells two folders apart.
            if cd.iSubItem == 1
                && p.views.view == views::View::Details
                && matches!(nav::source_of(app, p.tab), Some(Source::Search(_)))
            {
                draw_folder_cell(p.list, cd);
                return CDRF_SKIPDEFAULT;
            }
            CDRF_NEWFONT
        }
        _ => CDRF_DODEFAULT,
    }
}

/// Shorten a displayed filename only. Leave dotfiles and extensionless names to the native renderer.
fn fit_filename(name: &str, fits: impl Fn(&str) -> bool) -> Option<String> {
    let (stem, ext) = name.rsplit_once('.')?;
    if stem.is_empty() || ext.is_empty() || fits(name) {
        return None;
    }
    let chars: Vec<_> = stem.char_indices().map(|(i, _)| i).chain([stem.len()]).collect();
    for tail in (0..=4.min(chars.len().saturating_sub(2))).rev() {
        let end = chars.len() - 1 - tail;
        let suffix = format!("\u{2026}{}.{ext}", &stem[chars[end]..]);
        if fits(&suffix) {
            let n = chars[..end].partition_point(|&i| fits(&format!("{}{suffix}", &stem[..i])));
            return Some(format!("{}{suffix}", &stem[..chars[n.saturating_sub(1)]]));
        }
    }
    None
}

/// Display-space name gap uses the same resolved per-pane density as rows.
pub(crate) unsafe fn name_gap_px(app: *mut App, tab: usize, dpi: u32) -> i32 {
    crate::layout::row_icon_gap_px(theme::font_em(), views::pane_density(app, tab), dpi)
}

/// Actual bitmap trailing edge plus the semantic gap in native client coordinates.
fn file_name_start(icon: RECT, image_width: i32, gap_px: i32) -> i32 {
    crate::layout::row_name_start(
        crate::layout::Rect::from_edges(icon.left, icon.top, icon.right, icon.bottom),
        image_width,
        gap_px,
    )
}

fn small_image_width(list: HWND, dpi: i32) -> i32 {
    unsafe {
        let images = HIMAGELIST(
            SendMessageW(
                list,
                LVM_GETIMAGELIST,
                Some(WPARAM(LVSIL_SMALL as usize)),
                None,
            )
            .0,
        );
        let (mut w, mut h) = (0, 0);
        if !images.is_invalid()
            && ImageList_GetIconSize(images, Some(&mut w), Some(&mut h)).as_bool()
            && w > 0
        {
            return w;
        }
    }
    crate::layout::small_icon_px(dpi.max(1) as u32)
}

/// Name header and column measurements consume the same image + gap
/// projection as the Details painter; only an empty listing needs a fallback.
pub(crate) unsafe fn name_offset(list: HWND, dpi: i32, gap_px: i32) -> i32 {
    let width = small_image_width(list, dpi);
    name_offset_with_width(list, dpi, gap_px, width)
}

unsafe fn name_offset_with_width(list: HWND, dpi: i32, gap_px: i32, width: i32) -> i32 {
    if SendMessageW(list, LVM_GETITEMCOUNT, None, None).0 > 0
        && let Some(icon) = row_render_details::sub_rect(list, 0, LVIR_ICON)
        && icon.right > icon.left
    {
        let header = HWND(SendMessageW(list, LVM_GETHEADER, None, None).0 as *mut c_void);
        if !header.is_invalid()
            && let Some(col) = row_render_details::header_cell(header, list, 0, icon)
        {
            return (file_name_start(icon, width, gap_px) - col.left).max(0);
        }
    }
    // No row to measure yet: reserve the normal native small-image slot,
    // checkbox slot and the semantic gap, not another hard-coded 4 px gap.
    crate::layout::details_name_lead_px(dpi.max(1) as u32, width, ui::file_check_slot(list), gap_px)
}

/// Read-only hierarchy columns have the same small-image token but no
/// attached checkbox. For all columns take the active list's measured name
/// lead, never smaller than the stable slot/padding reserve (empty list,
/// narrow client, or image geometry not yet settled).
pub(crate) unsafe fn hierarchy_name_chrome_px(list: HWND, dpi: u32, gap: i32) -> i32 {
    let width = small_image_width(list, dpi as i32).max(crate::layout::small_icon_px(dpi));
    let floor = crate::layout::details_name_lead_px(dpi, width, ui::file_check_slot(list), gap);
    name_offset_with_width(list, dpi as i32, gap, width).max(floor)
        + crate::layout::details_name_trailing_pad_px(dpi)
}

/// A search row's Folder cell: the whole path when it fits, else its deepest whole folders after "…\\", the root in
/// front when that fits too, else the end of the last folder. Only the drawing is shortened: the text, sort, tooltip
/// and accessible value keep the path.
unsafe fn draw_folder_cell(list: HWND, cd: &NMLVCUSTOMDRAW) {
    let mut buf = [0u16; 1024];
    let mut item = LVITEMW {
        iSubItem: 1,
        pszText: PWSTR(buf.as_mut_ptr()),
        cchTextMax: buf.len() as i32,
        ..Default::default()
    };
    let n = SendMessageW(
        list,
        LVM_GETITEMTEXTW,
        Some(WPARAM(cd.nmcd.dwItemSpec)),
        Some(LPARAM(&mut item as *mut _ as isize)),
    )
    .0 as usize;
    let path = String::from_utf16_lossy(&buf[..n.min(buf.len())]);
    let dc = cd.nmcd.hdc;
    let inset = 6 * GetDpiForWindow(list) as i32 / 96;
    let mut r = RECT {
        left: cd.nmcd.rc.left + inset,
        right: cd.nmcd.rc.right - inset,
        ..cd.nmcd.rc
    };
    let room = r.right - r.left;
    let fits = |s: &str| {
        let w: Vec<u16> = s.encode_utf16().collect();
        let mut size = windows::Win32::Foundation::SIZE::default();
        let _ = windows::Win32::Graphics::Gdi::GetTextExtentPoint32W(dc, &w, &mut size);
        size.cx <= room
    };
    SetBkMode(dc, TRANSPARENT);
    SetTextColor(dc, cd.clrText);
    theme::draw_text(
        dc,
        &fit_path(&path, fits),
        &mut r,
        DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX,
    );
}

/// `path` shortened from its start to what `fits` accepts (see `draw_folder_cell`).
pub(crate) fn fit_path(path: &str, fits: impl Fn(&str) -> bool) -> String {
    if fits(path) {
        return path.to_string();
    }
    let segs: Vec<&str> = path.split('\\').collect();
    for k in 1..segs.len() {
        let tail = segs[k..].join("\\");
        if tail.is_empty() {
            continue;
        }
        let plain = format!("\u{2026}\\{tail}");
        if fits(&plain) {
            let rooted = format!("{}\\\u{2026}\\{tail}", segs[0]);
            return if k > 1 && fits(&rooted) {
                rooted
            } else {
                plain
            };
        }
    }
    // Not even the last folder fits: its end does.
    let last: Vec<char> =
        segs.iter().rev().find(|s| !s.is_empty()).unwrap_or(&path).chars().collect();
    (0..last.len())
        .map(|i| format!("\u{2026}{}", last[i..].iter().collect::<String>()))
        .find(|s| fits(s))
        .unwrap_or_default()
}

/// Group heading: one Filebox-owned text/chevron/rule projection inside
/// the native header rectangle. Native selection and folding stay unchanged.
unsafe fn draw_group(app: *mut App, p: &dual::PaneRef, cd: &NMLVCUSTOMDRAW) -> u32 {
    let id = cd.nmcd.dwItemSpec;
    let Some((groups, rows)) = shown_groups_of(app, p.tab) else {
        return CDRF_DODEFAULT;
    };
    let Some((label, first)) = groups.get(id) else {
        return CDRF_DODEFAULT;
    };
    let header = nav::group_header(label, *first, groups.get(id + 1).map_or(rows, |g| g.1));
    // None: a duplicate search's set, which does not fold and has no chevron.
    let folded = nav::listing_of(app, p.tab).map(|l| l.folded.contains(label));
    let (list, t, dc) = (p.list, &(*app).theme, cd.nmcd.hdc);
    let dpi = GetDpiForWindow(list);
    let tdpi = theme::text_dpi(dpi);
    let band = group_header_rect(list, id).unwrap_or(cd.rcText);
    let spacing = crate::layout::GroupHeaderSpacing::new(dpi, tdpi);
    let font = SendMessageW(list, WM_GETFONT, None, None).0;
    let old = SelectObject(
        dc,
        windows::Win32::Graphics::Gdi::HGDIOBJ(font as *mut c_void),
    );
    let wide: Vec<u16> = header.encode_utf16().collect();
    let mut measured = windows::Win32::Foundation::SIZE::default();
    let width = windows::Win32::Graphics::Gdi::GetTextExtentPoint32W(dc, &wide, &mut measured)
        .as_bool()
        .then_some(measured.cx);
    let plan = spacing.plan(
        crate::layout::Rect::from_edges(band.left, band.top, band.right, band.bottom),
        theme::line(dpi),
        folded.is_some(),
        width,
    );
    SetBkMode(dc, TRANSPARENT);
    SetTextColor(dc, COLORREF(t.secondary_text));
    if plan.label.w > 0 && plan.label.h > 0 {
        crate::theme::draw_text(
            dc,
            &header,
            &mut crate::ui::native_rect(plan.label),
            DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS | DT_NOPREFIX,
        );
    }
    SelectObject(dc, old);
    if let (Some(folded), Some(chevron)) = (folded, plan.chevron) {
        let icons = theme::icon_font(tdpi, 12);
        let old = SelectObject(dc, icons.into());
        let mut glyph = [crate::rtl::glyph(if folded { '\u{E76C}' } else { '\u{E70D}' }) as u16];
        let mut bounds = crate::ui::native_rect(chevron);
        if t.contrast.is_some()
            || !crate::line_icons::draw(
                dc,
                glyph[0] as u32,
                &bounds,
                plan.icon_px,
                t.secondary_text,
            )
        {
            DrawTextW(
                dc,
                &mut glyph,
                &mut bounds,
                DT_SINGLELINE | DT_VCENTER | DT_CENTER | DT_NOPREFIX,
            );
        }
        SelectObject(dc, old);
        let _ = DeleteObject(icons.into());
    }
    if let Some(rule) = plan.rule {
        let brush = CreateSolidBrush(COLORREF(t.border));
        FillRect(dc, &crate::ui::native_rect(rule), brush);
        let _ = DeleteObject(brush.into());
    }
    CDRF_SKIPDEFAULT
}

// ---- header filters ----------------------------------------------------------------------------

/// A filter's value menu: ids of the values from 1, then Clear.
const FILTER_CLEAR: usize = 1000;

/// What a click on a header must be to open the filter instead of sorting: the filter zone at its trailing edge,
/// 20 px at 96 DPI, on a column at least 48 px wide. Returns the zone's (left, right) in the header's coordinates
/// (a mirrored header counts them from the right, as its item rectangles do).
fn filter_zone(item_left: i32, item_right: i32, dpi: i32) -> Option<(i32, i32)> {
    (item_right - item_left >= crate::layout::HEADER_FILTER_MIN_DIP * dpi / 96).then(|| {
        (
            item_right - crate::layout::HEADER_FILTER_SLOT_DIP * dpi / 96,
            item_right,
        )
    })
}

/// Changes the active shell listing through `change` (its filters), then re-splits, sorts and groups it and puts the
/// list back in step: groups off before the item count changes and on after it, the selection kept by item.
pub(crate) unsafe fn refilter(app: *mut App, change: impl FnOnce(&mut nav::Listing)) {
    let list = (*app).list;
    set_groups(app, false);
    let Some(Source::Shell(l)) = &mut cur(app).source else {
        return set_groups(app, true);
    };
    // The count changes: no "everything is selected" shortcut (a row index may mean another item afterwards).
    let carry = snapshot(list, usize::MAX, |i| {
        l.items.get(i).map(|it| it.pidl.as_ptr() as usize)
    });
    change(l);
    let colors = nav::color_snapshot(app, l);
    nav::apply_filters(l, colors.as_ref());
    let n = l.items.len();
    views::reset(app, n);
    SendMessageW(
        list,
        LVM_SETITEMCOUNT,
        Some(WPARAM(n)),
        Some(LPARAM(LVSICF_NOSCROLL as isize)),
    );
    set_groups(app, true);
    restore(
        list,
        &carry,
        l.items.iter().map(|it| it.pidl.as_ptr() as usize),
    );
    let _ = InvalidateRect(Some(list), None, true);
    let header = HWND(SendMessageW(list, LVM_GETHEADER, None, None).0 as *mut c_void);
    let _ = InvalidateRect(Some(header), None, false);
    set_sort_arrow(app);
    ui::update_status(app);
    panes::schedule_preview(app);
}

/// Makes `labels` the group labels that pass in column `col` (none: the column is not filtered).
pub(crate) unsafe fn set_filter(app: *mut App, col: u32, labels: Vec<String>) {
    refilter(app, |l| {
        l.filters.retain(|f| f.0 != col);
        if !labels.is_empty() {
            l.filters.push((col, labels));
        }
    });
}

/// Filter value `v` as its menu entry: past 60 characters its middle gives way to an ellipsis, so a long value cannot make
/// the menu as wide as the screen (the value itself stays whole for the match); '&' doubled, as it would make an
/// accelerator of the next letter.
fn value_entry(v: &str) -> String {
    const MAX: usize = 60;
    let c: Vec<char> = v.chars().collect();
    let shown = if c.len() > MAX {
        format!(
            "{}\u{2026}{}",
            c[..MAX / 2].iter().collect::<String>(),
            c[c.len() - (MAX / 2 - 1)..].iter().collect::<String>()
        )
    } else {
        v.to_string()
    };
    shown.replace('&', "&&")
}

/// `labels` with `value` taken out when it is in, else put in.
fn toggled_label(labels: &[String], value: &str) -> Vec<String> {
    if labels.iter().any(|l| l == value) {
        labels.iter().filter(|l| *l != value).cloned().collect()
    } else {
        labels.iter().cloned().chain([value.to_string()]).collect()
    }
}

/// The values of column `col`'s filter at screen point (x, y), the labels that pass checked: a pick checks or unchecks
/// it and the menu opens again at once, until it is dismissed, so several can be picked; "Clear filter" ends it.
pub(crate) unsafe fn filter_menu(app: *mut App, col: u32, x: i32, y: i32) {
    if !crate::own_cols::sortable(col) || cur(app).loading.is_some() {
        return;
    }
    let Some(folder) = listing(app)
        .filter(|l| nav::filterable(l))
        .map(|l| l.folder.parsing_name.clone())
    else {
        return;
    };
    loop {
        // The menu pumps messages: a navigation that finished meanwhile shows another folder.
        let Some(l) = listing(app).filter(|l| l.folder.parsing_name == folder) else {
            return;
        };
        let colors = (col == crate::own_cols::Own::Color.index())
            .then(|| (*app).tags.directory_colors(&l.folder.parsing_name));
        let values = nav::filter_values(l, col, colors.as_ref());
        let on: Vec<String> =
            l.filters.iter().find(|f| f.0 == col).map(|f| f.1.clone()).unwrap_or_default();
        let mut entries: Vec<(usize, String)> =
            values.iter().enumerate().map(|(i, v)| (i + 1, value_entry(v))).collect();
        let checked: Vec<usize> = values
            .iter()
            .enumerate()
            .filter(|(_, v)| on.contains(v))
            .map(|(i, _)| i + 1)
            .collect();
        // A filter whose items are all gone still has its "Clear filter".
        if entries.is_empty() && on.is_empty() {
            return;
        }
        if !on.is_empty() {
            entries
                .extend([(0, String::new()), (FILTER_CLEAR, tr("menu.filter.clear").to_string())]);
        }
        let picked = ui::popup(app, &entries, &checked, x, y);
        if picked == 0 || !listing(app).is_some_and(|l| l.folder.parsing_name == folder) {
            return;
        }
        let labels = match values.get(picked.wrapping_sub(1)) {
            Some(v) => toggled_label(&on, v),
            None if picked == FILTER_CLEAR => Vec::new(),
            None => return,
        };
        set_filter(app, col, labels);
    }
}

/// The filter of header position `pos` at the header item's lower edge (a mirrored header's menu opens from its
/// reading start).
pub(crate) unsafe fn header_filter_menu(app: *mut App, header: HWND, pos: usize) {
    let Some(col) = listing(app)
        .and_then(|l| l.columns.get(pos))
        .map(|c| c.index)
        .filter(|&c| crate::own_cols::sortable(c))
    else {
        return;
    };
    let mut r = RECT::default();
    SendMessageW(
        header,
        HDM_GETITEMRECT,
        Some(WPARAM(pos)),
        Some(LPARAM(&mut r as *mut _ as isize)),
    );
    // Both corners, as a mirrored header's client x runs the other way.
    let mut p = [
        POINT {
            x: r.left,
            y: r.bottom,
        },
        POINT {
            x: r.right,
            y: r.bottom,
        },
    ];
    windows::Win32::Graphics::Gdi::MapWindowPoints(Some(header), None, &mut p);
    let below = RECT {
        left: p[0].x.min(p[1].x),
        right: p[0].x.max(p[1].x),
        top: p[0].y,
        bottom: p[0].y,
    };
    filter_menu(app, col, crate::rtl::menu_x(&below), below.bottom);
}

/// The Sort menu's "Filter by" pick for column `col`: at its header item when the header shows, else under the Sort
/// button.
pub(crate) unsafe fn filter_by(app: *mut App, pos: usize, fallback: (i32, i32)) {
    let list = (*app).list;
    let header = HWND(SendMessageW(list, LVM_GETHEADER, None, None).0 as *mut c_void);
    let shown = (*app).views.view == views::View::Details
        && IsWindowVisible(header).as_bool()
        && SendMessageW(header, HDM_GETITEMCOUNT, None, None).0 as usize > pos;
    if shown {
        header_filter_menu(app, header, pos);
    } else if let Some(col) = listing(app).and_then(|l| l.columns.get(pos)).map(|c| c.index) {
        filter_menu(app, col, fallback.0, fallback.1);
    }
}

/// The smoke checks' hooks on the list, window messages only: WM_APP+0x60 folds group `wparam` (toggling), answering 1
/// when it is folded now, -1 when there is no such group; +0x61 answers what the list says of group `wparam` (bit 0
/// folded) and the listing says (bit 1 folded); +0x62 where group `wparam`'s chevron is, as x | y << 16 in the list's
/// client area (-1 for none). Any program of the user can send them, release builds too: they fold a group as its
/// chevron does and read states, nothing more.
unsafe fn group_hook(app: *mut App, msg: u32, wparam: WPARAM) -> LRESULT {
    let list = (*app).list;
    let id = wparam.0;
    let folded = listing(app).and_then(|l| l.groups.get(id).map(|g| l.folded.contains(&g.0)));
    match (msg - WM_APP, folded) {
        (0x60, Some(was)) => {
            set_folded(app, id, !was);
            LRESULT(isize::from(!was))
        }
        (0x61, folded) => {
            let list_says = SendMessageW(
                list,
                LVM_GETGROUPSTATE,
                Some(wparam),
                Some(LPARAM(LVGS_COLLAPSED.0 as isize)),
            )
            .0 as u32
                & LVGS_COLLAPSED.0
                != 0;
            LRESULT(isize::from(list_says) | isize::from(folded == Some(true)) << 1)
        }
        (0x62, Some(_)) => {
            let dpi = GetDpiForWindow(list);
            let spacing = crate::layout::GroupHeaderSpacing::new(dpi, theme::text_dpi(dpi));
            group_header_rect(list, id)
                .and_then(|r| group_plan(spacing, r, theme::line(dpi)).hit)
                .map_or(LRESULT(-1), |z| {
                    LRESULT((z.x + z.w / 2) as isize | (((z.y + z.h / 2) as isize) << 16))
                })
        }
        _ => LRESULT(-1),
    }
}

/// Group `id`'s header rectangle in the list's client coordinates.
unsafe fn group_header_rect(list: HWND, id: usize) -> Option<RECT> {
    let mut r = RECT {
        top: LVGGR_HEADER as i32,
        ..Default::default()
    };
    (SendMessageW(
        list,
        LVM_GETGROUPRECT,
        Some(WPARAM(id)),
        Some(LPARAM(&mut r as *mut _ as isize)),
    )
    .0 != 0)
        .then_some(r)
}

/// Hit and smoke projection of a foldable heading. Text width only affects
/// the optional rule, not the chevron, label start or hit boundaries.
fn group_plan(
    spacing: crate::layout::GroupHeaderSpacing,
    r: RECT,
    measured_line: i32,
) -> crate::layout::GroupHeaderPlan {
    spacing.plan(
        crate::layout::Rect::from_edges(r.left, r.top, r.right, r.bottom),
        measured_line,
        true,
        None,
    )
}

/// Last list input was keyboard navigation (focus ring visible).
pub(crate) static KEYBOARD_FOCUS: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// A click on a chevron is in progress: its button release is swallowed too.
static FOLD_CLICK: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The group whose chevron the client point `pt` is on.
unsafe fn chevron_hit(app: *mut App, pt: POINT) -> Option<usize> {
    let list = (*app).list;
    let dpi = GetDpiForWindow(list);
    let spacing = crate::layout::GroupHeaderSpacing::new(dpi, theme::text_dpi(dpi));
    let line = theme::line(dpi);
    (0..listing(app)?.groups.len()).find(|&id| {
        group_header_rect(list, id).is_some_and(|r| {
            group_plan(spacing, r, line).hit.is_some_and(|hit| {
                (hit.x..hit.right()).contains(&pt.x) && (hit.y..hit.bottom()).contains(&pt.y)
            })
        })
    })
}

/// The number of the group labelled `label` in `groups` (label, first row).
fn group_named(groups: &[(String, usize)], label: &str) -> Option<usize> {
    groups.iter().position(|g| g.0 == label)
}

/// The rows of group `id` of `groups` (label, first row) over `len` rows.
pub(crate) fn group_span(
    groups: &[(String, usize)],
    len: usize,
    id: usize,
) -> std::ops::Range<usize> {
    groups.get(id).map_or(0..0, |g| g.1..groups.get(id + 1).map_or(len, |n| n.1))
}

/// Set while `unselect_folded` deselects: each deselection notifies again.
static UNSELECTING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The one rule for folded groups and the selection, run after every selection change (a drag, Shift+click, Select
/// all, Invert, a message): no row of a folded group stays selected, as the status bar, Delete, Copy and Properties
/// all read the selection and nobody acts on rows they cannot see. Nothing to do when nothing is folded, so Select all
/// stays one message there.
unsafe fn unselect_folded(app: *mut App) {
    if crate::column_browser::enabled(app) {
        return;
    }
    let spans: Vec<std::ops::Range<usize>> = match listing(app) {
        Some(l) if !l.folded.is_empty() => (0..l.groups.len())
            .filter(|&id| l.folded.contains(&l.groups[id].0))
            .map(|id| group_span(&l.groups, l.items.len(), id))
            .collect(),
        _ => return,
    };
    if UNSELECTING.swap(true, std::sync::atomic::Ordering::Relaxed) {
        return;
    }
    let list = (*app).list;
    for rows in spans {
        let mut i = rows.start as isize - 1;
        loop {
            i = SendMessageW(
                list,
                LVM_GETNEXTITEM,
                Some(WPARAM(i as usize)),
                Some(LPARAM(LVNI_SELECTED as isize)),
            )
            .0;
            if i < 0 || i as usize >= rows.end {
                break;
            }
            set_item_state(
                list,
                i as usize,
                LIST_VIEW_ITEM_STATE_FLAGS(0),
                LVIS_SELECTED,
            );
        }
    }
    UNSELECTING.store(false, std::sync::atomic::Ordering::Relaxed);
}

/// The first row of the first group after `id` that is not folded.
fn next_open_row(
    groups: &[(String, usize)],
    folded: &std::collections::HashSet<String>,
    id: usize,
) -> Option<usize> {
    groups.iter().skip(id + 1).find(|g| !folded.contains(&g.0)).map(|g| g.1)
}

/// Folds or unfolds group `id` of the active listing: the list's state and the listing's own record of it. Folding takes
/// the group's rows out of the selection (rows nobody can see must not be acted on) and moves the focus off them.
pub(crate) unsafe fn set_folded(app: *mut App, id: usize, fold: bool) {
    let Some(Source::Shell(l)) = &mut cur(app).source else {
        return;
    };
    let Some((label, _)) = l.groups.get(id) else {
        return;
    };
    if fold {
        l.folded.insert(label.clone())
    } else {
        l.folded.remove(label)
    };
    let rows = group_span(&l.groups, l.items.len(), id);
    let next = next_open_row(&l.groups, &l.folded, id);
    let list = (*app).list;
    if fold {
        unselect_folded(app);
        let focus = SendMessageW(
            list,
            LVM_GETNEXTITEM,
            Some(WPARAM(usize::MAX)),
            Some(LPARAM(LVNI_FOCUSED as isize)),
        )
        .0;
        if let Some(f) = usize::try_from(focus).ok().filter(|f| rows.contains(f)) {
            match next {
                Some(n) => set_item_state(list, n, LVIS_FOCUSED, LVIS_FOCUSED),
                None => set_item_state(list, f, LIST_VIEW_ITEM_STATE_FLAGS(0), LVIS_FOCUSED),
            }
        }
    }
    let g = LVGROUP {
        cbSize: size_of::<LVGROUP>() as u32,
        mask: LVGF_STATE,
        state: LIST_VIEW_GROUP_STATE_FLAGS(if fold { LVGS_COLLAPSED.0 } else { 0 }),
        stateMask: LVGS_COLLAPSED,
        ..Default::default()
    };
    SendMessageW(
        list,
        LVM_SETGROUPINFO,
        Some(WPARAM(id)),
        Some(LPARAM(&g as *const _ as isize)),
    );
    ui::update_status(app);
}

/// Folds or unfolds every group of the active listing (the Sort menu's entries).
pub(crate) unsafe fn fold_all(app: *mut App, fold: bool) {
    for id in 0..listing(app).map_or(0, |l| l.groups.len()) {
        set_folded(app, id, fold);
    }
}

/// The group whose header band holds the list's client point `pt`.
unsafe fn group_at(app: *mut App, pt: POINT) -> Option<usize> {
    let list = (*app).list;
    (0..listing(app)?.groups.len()).find(|&id| {
        group_header_rect(list, id)
            .is_some_and(|r| (r.left..r.right).contains(&pt.x) && (r.top..r.bottom).contains(&pt.y))
    })
}

/// The menu of a right click on group `id`'s header, at the screen point `at`.
unsafe fn group_menu(app: *mut App, id: usize, at: POINT) {
    let Some(label) = listing(app).and_then(|l| l.groups.get(id)).map(|g| g.0.clone()) else {
        return;
    };
    let folded = listing(app).is_some_and(|l| l.folded.contains(&label));
    let entries = [
        (
            1,
            tr(if folded {
                "menu.group.expand"
            } else {
                "menu.group.collapse"
            })
            .to_string(),
        ),
        (0, String::new()),
        (2, tr("menu.sort.collapse_all").to_string()),
        (3, tr("menu.sort.expand_all").to_string()),
    ];
    let picked = ui::popup(app, &entries, &[], at.x, at.y);
    // The menu pumps messages: a reload meanwhile may have renumbered the groups, so the label finds the group again.
    let Some(id) = listing(app).and_then(|l| group_named(&l.groups, &label)) else {
        return;
    };
    match picked {
        1 => set_folded(app, id, !folded),
        2 => fold_all(app, true),
        3 => fold_all(app, false),
        _ => {}
    }
}

/// The list's own timer that restores full-row select during a marquee (an id the ListView's own timers do not use).
const MARQUEE_TIMER: usize = 0x5258;

// There is one mouse pointer per UI thread. Track its file-list HWND and row,
// not the active tab (inactive dual panes need the same hover behavior).
thread_local! {
    static ROW_HOT: Cell<Option<(isize, usize)>> = const { Cell::new(None) };
    static ROW_TRACK: Cell<Option<isize>> = const { Cell::new(None) };
}

/// A delayed leave from another pane must not clear the current pane's hover.
fn next_row_hot(
    old: Option<(isize, usize)>,
    list: isize,
    row: Option<usize>,
) -> Option<(isize, usize)> {
    match row {
        Some(i) => Some((list, i)),
        None if old.is_some_and(|(h, _)| h == list) => None,
        None => old,
    }
}

unsafe fn set_row_hot(list: HWND, row: Option<usize>) {
    let old = ROW_HOT.get();
    let next = next_row_hot(old, list.0 as isize, row);
    if next == old {
        return;
    }
    ROW_HOT.set(next);
    // Only the two rows that changed, never re-hit-test during paint.
    for (h, i) in [old, next].into_iter().flatten() {
        let hwnd = HWND(h as *mut c_void);
        if IsWindow(Some(hwnd)).as_bool()
            && i < SendMessageW(hwnd, LVM_GETITEMCOUNT, None, None).0.max(0) as usize
        {
            SendMessageW(
                hwnd,
                LVM_REDRAWITEMS,
                Some(WPARAM(i)),
                Some(LPARAM(i as isize)),
            );
        }
    }
}

unsafe fn update_row_hover(hwnd: HWND, msg: u32, lparam: LPARAM) -> Option<usize> {
    let id = hwnd.0 as isize;
    match msg {
        WM_MOUSEMOVE => {
            if ROW_TRACK.get() != Some(id) {
                let mut tme = TRACKMOUSEEVENT {
                    cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: hwnd,
                    dwHoverTime: 0,
                };
                if TrackMouseEvent(&mut tme).is_ok() {
                    ROW_TRACK.set(Some(id));
                }
            }
            let mut ht = LVHITTESTINFO {
                pt: POINT {
                    x: lparam.0 as i16 as i32,
                    y: (lparam.0 >> 16) as i16 as i32,
                },
                ..Default::default()
            };
            let row = usize::try_from(
                SendMessageW(
                    hwnd,
                    LVM_HITTEST,
                    None,
                    Some(LPARAM(&mut ht as *mut _ as isize)),
                )
                .0,
            )
            .ok();
            set_row_hot(hwnd, row);
            row
        }
        WM_MOUSELEAVE => {
            if ROW_TRACK.get() == Some(id) {
                ROW_TRACK.set(None);
            }
            set_row_hot(hwnd, None);
            None
        }
        WM_NCDESTROY => {
            if ROW_TRACK.get() == Some(id) {
                ROW_TRACK.set(None);
            }
            ROW_HOT.set(next_row_hot(ROW_HOT.get(), id, None));
            None
        }
        WM_VSCROLL | WM_HSCROLL | WM_MOUSEWHEEL | WM_MOUSEHWHEEL | LVM_SCROLL | WM_SIZE
        | WM_SHOWWINDOW | LVM_SETITEMCOUNT | LVM_SETVIEW | WM_KEYDOWN => {
            // Row geometry/identity changed; no stale highlight after scroll,
            // view switch, hide, reload or keyboard navigation.
            set_row_hot(hwnd, None);
            None
        }
        _ => None,
    }
}

/// Window property on the header: the hovered column + 1 (0 none). The header never reports CDIS_HOT to a
/// custom draw that skips its default painting, so the hover is tracked here (#79).
const HEADER_HOT: PCWSTR = w!("FileboxHeaderHot");

/// The header item a hit test names as hovered: + 1, or 0 for none (empty space right of the last column).
fn hot_slot(flags: u32, item: i32) -> usize {
    use windows::Win32::UI::Controls::HHT_NOWHERE;
    if item < 0 || flags & HHT_NOWHERE.0 != 0 {
        0
    } else {
        item as usize + 1
    }
}

unsafe fn set_header_hot(hwnd: HWND, slot: usize) {
    use windows::Win32::UI::WindowsAndMessaging::{GetPropW, SetPropW};
    if GetPropW(hwnd, HEADER_HOT).0 as usize != slot {
        let _ = SetPropW(
            hwnd,
            HEADER_HOT,
            Some(windows::Win32::Foundation::HANDLE(slot as *mut c_void)),
        );
        let _ = InvalidateRect(Some(hwnd), None, false);
    }
}

/// The header position whose filter zone the client point in `lparam` is in, where a click opens the filter instead of
/// sorting; None off a filterable shell listing, on a divider (resizing wins) or in a column too narrow for the zone.
unsafe fn filter_zone_at(app: *mut App, header: HWND, lparam: LPARAM) -> Option<usize> {
    use windows::Win32::UI::Controls::{
        HDHITTESTINFO,
        HDM_HITTEST,
        HHT_ONDIVIDER,
        HHT_ONDIVOPEN,
        HHT_ONHEADER,
    };
    let l = listing(app).filter(|l| nav::filterable(l) && cur(app).loading.is_none())?;
    let pt = POINT {
        x: lparam.0 as i16 as i32,
        y: (lparam.0 >> 16) as i16 as i32,
    };
    let mut ht = HDHITTESTINFO {
        pt,
        ..Default::default()
    };
    SendMessageW(
        header,
        HDM_HITTEST,
        None,
        Some(LPARAM(&mut ht as *mut _ as isize)),
    );
    if ht.flags.0 & HHT_ONHEADER.0 == 0 || ht.flags.0 & (HHT_ONDIVIDER.0 | HHT_ONDIVOPEN.0) != 0 {
        return None;
    }
    let pos = usize::try_from(ht.iItem)
        .ok()
        .filter(|&p| l.columns.get(p).is_some_and(|c| crate::own_cols::sortable(c.index)))?;
    let mut r = RECT::default();
    SendMessageW(
        header,
        HDM_GETITEMRECT,
        Some(WPARAM(pos)),
        Some(LPARAM(&mut r as *mut _ as isize)),
    );
    let (from, to) = filter_zone(r.left, r.right, GetDpiForWindow(header) as i32)?;
    (from..to).contains(&pt.x).then_some(pos)
}

pub(crate) unsafe extern "system" fn header_subclass(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    _id: usize,
    data: usize,
) -> LRESULT {
    use windows::Win32::UI::Controls::{HDHITTESTINFO, HDM_HITTEST, WM_MOUSELEAVE};
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        TME_LEAVE,
        TRACKMOUSEEVENT,
        TrackMouseEvent,
    };
    use windows::Win32::UI::WindowsAndMessaging::RemovePropW;
    let _enter = dual::Enter::new(data as *mut App);
    // Gate 1 for the column header: its pane is focused before a click sorts, filters or resizes, so the column change
    // is saved for that pane's folder.
    let list = GetParent(hwnd).unwrap_or_default();
    if matches!(msg, WM_LBUTTONDOWN | WM_LBUTTONDBLCLK | WM_RBUTTONDOWN)
        && list != (*(data as *mut App)).list
        && !dual::focus_list(data as *mut App, list)
    {
        return LRESULT(0);
    }
    match msg {
        WM_MOUSEMOVE => {
            let mut ht = HDHITTESTINFO {
                pt: POINT {
                    x: lparam.0 as i16 as i32,
                    y: (lparam.0 >> 16) as i16 as i32,
                },
                ..Default::default()
            };
            SendMessageW(
                hwnd,
                HDM_HITTEST,
                None,
                Some(LPARAM(&mut ht as *mut _ as isize)),
            );
            set_header_hot(hwnd, hot_slot(ht.flags.0, ht.iItem));
            let mut tme = TRACKMOUSEEVENT {
                cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                dwFlags: TME_LEAVE,
                hwndTrack: hwnd,
                dwHoverTime: 0,
            };
            let _ = TrackMouseEvent(&mut tme);
        }
        WM_MOUSELEAVE => set_header_hot(hwnd, 0),
        WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => {
            if let Some(pos) = filter_zone_at(data as *mut App, hwnd, lparam) {
                header_filter_menu(data as *mut App, hwnd, pos);
                return LRESULT(0);
            }
        }
        WM_NCDESTROY => {
            let _ = RemovePropW(hwnd, HEADER_HOT);
        }
        _ => {}
    }
    let r = DefSubclassProc(hwnd, msg, wparam, lparam);
    if msg == HDM_LAYOUT {
        let l = &*(lparam.0 as *const HDLAYOUT);
        let h = crate::theme::band(32, 8, GetDpiForWindow(hwnd));
        (*l.pwpos).cy = h;
        (*l.prc).top = (*l.pwpos).y + h;
    }
    r
}

thread_local! {
    /// The row (list, index) whose item stage just found it selected, for its cells' ink.
    static SEL_ROW: Cell<Option<(isize, usize)>> = const { Cell::new(None) };
    /// The list font (handle) and its 600 weight copy, for the column headings.
    static HEADER_FONT: Cell<(isize, isize)> = const { Cell::new((0, 0)) };
    static UNDERLINE_FONT: Cell<(isize, isize)> = const { Cell::new((0, 0)) };
}

/// Derived fonts are owned by this UI thread. Invalidate before an old base font is deleted,
/// not on a palette-only change: Windows can reuse its numeric HFONT value for a new recipe.
pub(crate) unsafe fn invalidate_derived_fonts() {
    for cell in [&HEADER_FONT, &UNDERLINE_FONT] {
        let (_, owned) = cell.replace((0, 0));
        if owned != 0 {
            let _ = DeleteObject(HFONT(owned as *mut c_void).into());
        }
    }
}

/// The 600 weight copy of `font`, made once per font (the list's changes with the DPI, text size and theme).
pub(crate) unsafe fn semibold(font: HFONT) -> HFONT {
    let (base, bold) = HEADER_FONT.get();
    if base == font.0 as isize && bold != 0 {
        return HFONT(bold as *mut c_void);
    }
    let mut lf = windows::Win32::Graphics::Gdi::LOGFONTW::default();
    if windows::Win32::Graphics::Gdi::GetObjectW(
        font.into(),
        size_of::<windows::Win32::Graphics::Gdi::LOGFONTW>() as i32,
        Some(&mut lf as *mut _ as *mut c_void),
    ) == 0
    {
        return font;
    }
    lf.lfWeight = 600;
    let made = windows::Win32::Graphics::Gdi::CreateFontIndirectW(&lf);
    if made.is_invalid() {
        return font;
    }
    if bold != 0 {
        let _ = DeleteObject(HFONT(bold as *mut c_void).into());
    }
    HEADER_FONT.set((font.0 as isize, made.0 as isize));
    made
}

thread_local! {
    /// The list is handling the user's own click or key (its modal drag-select loop included).
    static USER_INPUT: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Puts `USER_INPUT` back as it was when dropped, whichever way the subclass returns.
struct UserInput(bool);

impl Drop for UserInput {
    fn drop(&mut self) {
        USER_INPUT.set(self.0);
    }
}

/// A checkbox press is consumed before the native list handles it; the
/// matching up is eaten too (including the second press of a double click).
const CHECK_PRESS: PCWSTR = w!("Filebox.CheckPress");

/// Native hit-testing still identifies the item; the Tile plan owns
/// its checkbox slot. Other views retain the native state-image hit zone.
unsafe fn checkbox_row_at(app: *mut App, list: HWND, point: POINT) -> Option<usize> {
    let mut hit = LVHITTESTINFO {
        pt: point,
        ..Default::default()
    };
    SendMessageW(
        list,
        LVM_HITTEST,
        None,
        Some(LPARAM(&mut hit as *mut _ as isize)),
    );
    if let Some(p) = dual::pane_of(app, list)
        && matches!(p.views.view, views::View::Tiles | views::View::Content)
    {
        let cols = nav::source_of(app, p.tab)?.column_count();
        let metrics = views::tile_metrics(
            list,
            p.views.view,
            1 + views::tile_columns(p.views.view, cols).len(),
        );
        return row_render_icons::tile_checkbox_at(list, metrics, point, &hit);
    }
    if dual::pane_of(app, list).is_some_and(|p| p.views.view.is_grid()) {
        return row_render_icons::grid_checkbox_at(list, point, &hit);
    }
    (hit.iItem >= 0 && hit.flags.0 & LVHT_ONITEMSTATEICON.0 != 0).then_some(hit.iItem as usize)
}

unsafe fn check_input(app: *mut App, list: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> bool {
    match msg {
        WM_LBUTTONUP => {
            let pressed = GetPropW(list, CHECK_PRESS).0 as usize != 0;
            let _ = RemovePropW(list, CHECK_PRESS);
            return pressed;
        }
        WM_CANCELMODE | WM_CAPTURECHANGED => {
            let _ = RemovePropW(list, CHECK_PRESS);
            return false;
        }
        WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => {
            let _ = RemovePropW(list, CHECK_PRESS);
        }
        _ => return false,
    }
    if ui::file_check_images(list).is_none() {
        return false;
    }
    // Shift-click keeps the native range-selection path. Ctrl or plain
    // click on the actual state image toggles only that row, as a checkbox.
    if wparam.0 & windows::Win32::System::SystemServices::MK_SHIFT.0 as usize != 0 {
        return false;
    }
    let point = POINT {
        x: lparam.0 as i16 as i32,
        y: (lparam.0 >> 16) as i16 as i32,
    };
    let Some(row) = checkbox_row_at(app, list, point) else {
        return false;
    };
    let _ = SetPropW(
        list,
        CHECK_PRESS,
        Some(windows::Win32::Foundation::HANDLE(
            std::ptr::dangling_mut::<c_void>(),
        )),
    );
    if msg != WM_LBUTTONDBLCLK {
        let Some(tab) = crate::context_menu::TabIdentity::capture(cur(app)) else {
            return true;
        };
        let Some(identity) = source(app).and_then(|s| crate::context_menu::row(s, row)) else {
            return true;
        };
        let _ = SetFocus(Some(list));
        if (*app).list != list || !tab.matches(cur(app)) {
            return true;
        }
        if checkbox_row_at(app, list, point) != Some(row)
            || source(app).and_then(|s| crate::context_menu::row(s, row)).as_ref()
                != Some(&identity)
        {
            return true;
        }
        let selected = SendMessageW(
            list,
            LVM_GETITEMSTATE,
            Some(WPARAM(row)),
            Some(LPARAM(LVIS_SELECTED.0 as isize)),
        )
        .0 != 0;
        set_item_state(
            list,
            row,
            LIST_VIEW_ITEM_STATE_FLAGS(if selected { 0 } else { LVIS_SELECTED.0 }),
            LVIS_SELECTED,
        );
        set_item_state(list, row, LVIS_FOCUSED, LVIS_FOCUSED);
        SendMessageW(list, LVM_SETSELECTIONMARK, None, Some(LPARAM(row as isize)));
    }
    true
}

/// Middle-click support (the ListView ignores the middle button), the flat header and the card's rounded corners.
pub(crate) unsafe extern "system" fn subclass(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    _id: usize,
    data: usize,
) -> LRESULT {
    let _enter = dual::Enter::new(data as *mut App);
    let input = (WM_KEYFIRST..=WM_KEYLAST).contains(&msg)
        || ((WM_MOUSEFIRST..=WM_MOUSELAST).contains(&msg) && msg != WM_MOUSEMOVE);
    let _user = input.then(|| UserInput(USER_INPUT.replace(true)));
    // Only the header's custom draw; the label tooltip sends NM_CUSTOMDRAW too.
    if msg == WM_NOTIFY
        && (*(lparam.0 as *const NMHDR)).code == NM_CUSTOMDRAW
        && (*(lparam.0 as *const NMHDR)).hwndFrom.0
            == SendMessageW(hwnd, LVM_GETHEADER, None, None).0 as *mut _
    {
        return LRESULT(
            draw_header(data as *mut App, hwnd, &*(lparam.0 as *const NMCUSTOMDRAW)) as isize,
        );
    }
    // The custom-draw prepaint fills the whole client with the surface color, so
    // the default background erase only flashes white first (visible when a menu
    // uncovers the list). Suppress it.
    if msg == WM_ERASEBKGND {
        return LRESULT(1);
    }
    if msg == WM_KEYDOWN {
        KEYBOARD_FOCUS.store(true, std::sync::atomic::Ordering::Relaxed);
    } else if matches!(msg, WM_LBUTTONDOWN | WM_RBUTTONDOWN) {
        KEYBOARD_FOCUS.store(false, std::sync::atomic::Ordering::Relaxed);
    }
    if matches!(
        msg,
        LVM_SETITEMCOUNT | LVM_INSERTCOLUMNW | LVM_DELETECOLUMN | WM_NCDESTROY
    ) {
        crate::column_layout::invalidate(hwnd);
    }
    if msg == WM_DESTROY || msg == WM_NCDESTROY {
        ui::release_file_checks(hwnd);
        release_group_band(hwnd);
        nav::clear_column_width_mark(hwnd);
        let _ = RemovePropW(hwnd, CHECK_PRESS);
    }
    let hover_row = update_row_hover(hwnd, msg, lparam);
    // Gate 1: a press or the focus in the other pane's list moves the focus to that pane before the list acts on it.
    if hwnd != (*(data as *mut App)).list {
        if matches!(
            msg,
            WM_SETFOCUS
                | WM_LBUTTONDOWN
                | WM_LBUTTONDBLCLK
                | WM_RBUTTONDOWN
                | WM_MBUTTONDOWN
                | WM_MBUTTONUP
                | WM_CONTEXTMENU
                | WM_MOUSEWHEEL
        ) {
            dual::focus_list(data as *mut App, hwnd);
        }
        // Still the other pane's (a handler below is pumping): only the list's own handling and our passive hooks.
        if hwnd != (*(data as *mut App)).list {
            return other_list_message(data as *mut App, hwnd, msg, wparam, lparam);
        }
    }
    let app = data as *mut App;
    if crate::column_browser::loading(app) && (input || msg == WM_CONTEXTMENU) {
        return LRESULT(0);
    }
    if crate::column_browser::enabled(app) {
        if msg == WM_MOUSEWHEEL && GetKeyState(VK_CONTROL.0 as i32) < 0 {
            return LRESULT(0);
        }
        if msg == WM_KEYDOWN
            && GetKeyState(VK_CONTROL.0 as i32) >= 0
            && GetKeyState(VK_MENU.0 as i32) >= 0
            && GetKeyState(VK_SHIFT.0 as i32) >= 0
            && ((*app).renaming.is_none())
        {
            let key = VIRTUAL_KEY(wparam.0 as u16);
            // The visual direction mirrors with the system layout.
            if matches!(key, VK_LEFT | VK_RIGHT) {
                let forward = (key == VK_RIGHT) != fm_core::i18n::is_rtl();
                if crate::column_browser::step(app, forward) {
                    return LRESULT(0);
                }
            }
        }
        if msg == WM_MOUSEHWHEEL
            || (msg == WM_MOUSEWHEEL
                && GetKeyState(VK_SHIFT.0 as i32) < 0
                && GetKeyState(VK_CONTROL.0 as i32) >= 0)
        {
            let delta = (wparam.0 >> 16) as i16;
            let forward = if msg == WM_MOUSEHWHEEL {
                delta > 0
            } else {
                delta < 0
            };
            if crate::column_browser::scroll(app, forward != fm_core::i18n::is_rtl()) {
                return LRESULT(0);
            }
        }
    }
    if check_input(data as *mut App, hwnd, msg, wparam, lparam) {
        return LRESULT(0);
    }
    // The user finished resizing or reordering a header. Read the order
    // after the native event, but persist only an explicitly resized column.
    if msg == WM_NOTIFY {
        let nm = &*(lparam.0 as *const NMHDR);
        if matches!(nm.code, HDN_ENDTRACKW | HDN_ENDDRAG | HDN_DIVIDERDBLCLICKW)
            && nm.hwndFrom.0 as usize == SendMessageW(hwnd, LVM_GETHEADER, None, None).0 as usize
        {
            let app = data as *mut App;
            if crate::column_browser::enabled(app) {
                return LRESULT(0);
            }
            nav::flush_columns(app);
            let header = &*(lparam.0 as *const NMHEADERW);
            let pos = usize::try_from(header.iItem).ok();
            if nm.code == HDN_DIVIDERDBLCLICKW {
                // Consume the notification before ListView's default native
                // autosize can bypass the bounded column solver.
                fit_column(app, pos);
                return LRESULT(0);
            }
            if nm.code == HDN_ENDTRACKW
                && let Some(pos) = pos
            {
                nav::mark_column_width(app, pos);
            }
            SetTimer(Some((*app).hwnd), crate::TIMER_COLUMNS, 100, None);
        }
    }
    if (WM_APP + 0x60..=WM_APP + 0x62).contains(&msg) {
        return group_hook(data as *mut App, msg, wparam);
    }
    if msg == WM_APP + 0x63 {
        return drop_hook(data as *mut App, hwnd, wparam, lparam);
    }
    // The marked row moves away from the pointer; the next DragOver marks the one under it.
    if matches!(
        msg,
        WM_VSCROLL | WM_HSCROLL | WM_MOUSEWHEEL | WM_MOUSEHWHEEL | LVM_SCROLL
    ) {
        set_drop_row(data as *mut App, None);
    }
    if msg == WM_MBUTTONUP {
        let mut ht = LVHITTESTINFO {
            pt: POINT {
                x: lparam.0 as i16 as i32,
                y: (lparam.0 >> 16) as i16 as i32,
            },
            ..Default::default()
        };
        let i = SendMessageW(
            hwnd,
            LVM_HITTEST,
            None,
            Some(LPARAM(&mut ht as *mut _ as isize)),
        )
        .0;
        if i >= 0 {
            open_in_background(data as *mut App, i as usize);
        }
        return LRESULT(0);
    }
    let app = data as *mut App;
    // A right click on the header: the column chooser (the header is the wParam, the point is in screen coordinates).
    if msg == WM_CONTEXTMENU
        && wparam.0 != 0
        && wparam.0 == SendMessageW(hwnd, LVM_GETHEADER, None, None).0 as usize
    {
        if !crate::column_browser::enabled(app) {
            crate::commands::column_menu(
                app,
                lparam.0 as i16 as i32,
                (lparam.0 >> 16) as i16 as i32,
            );
        }
        return LRESULT(0);
    }
    // Shift+F10 and the Menu key (a right click arrives as NM_RCLICK instead).
    if msg == WM_CONTEXTMENU && lparam.0 as i32 == -1 {
        let focus = SendMessageW(
            hwnd,
            LVM_GETNEXTITEM,
            Some(WPARAM(usize::MAX)),
            Some(LPARAM(LVNI_FOCUSED as isize)),
        )
        .0;
        let on_item = focus >= 0
            && SendMessageW(
                hwnd,
                LVM_GETITEMSTATE,
                Some(WPARAM(focus as usize)),
                Some(LPARAM(LVIS_SELECTED.0 as isize)),
            )
            .0 != 0;
        show_menu(
            app,
            on_item,
            Some(menu_point(hwnd, on_item.then_some(focus as usize))),
        );
        return LRESULT(0);
    }
    // Explorer box-selects when a drag starts on an unselected row's other columns (a selected row drags from any
    // column); a full-row ListView would drag the item. So such a press reaches the ListView with full-row select
    // off: to it the press is on blank space and a drag draws a marquee. A timer that fires inside the marquee's
    // loop turns full-row back on, else the marquee would only take rows whose name it touches. A press released
    // without a drag runs again with full-row on, as a click on the row. shortcut: a drag from blank space right of
    // a name drags the item, unlike Explorer; measure the name's text width if that matters.
    let full = LVS_EX_FULLROWSELECT as usize;
    if msg == WM_TIMER && wparam.0 == MARQUEE_TIMER {
        let _ = KillTimer(Some(hwnd), MARQUEE_TIMER);
        SendMessageW(
            hwnd,
            LVM_SETEXTENDEDLISTVIEWSTYLE,
            Some(WPARAM(full)),
            Some(LPARAM(full as isize)),
        );
        return LRESULT(0);
    }
    // A click on a group header's chevron folds the group; nothing else of the header is a button (the list's own
    // hit test finds no group header on this list, measured).
    if msg == WM_LBUTTONDOWN {
        FOLD_CLICK.store(false, std::sync::atomic::Ordering::Relaxed); // a release that never came
    }
    // A double click anywhere on the header band folds or unfolds the group too, through the listing: comctl32 would fold
    // it on its own, unknown to the listing. On the chevron the press before it already folded: the pair ends where two
    // clicks would, as in Explorer.
    let pt = POINT {
        x: lparam.0 as i16 as i32,
        y: (lparam.0 >> 16) as i16 as i32,
    };
    let fold_at = match msg {
        WM_LBUTTONDOWN => chevron_hit(app, pt),
        WM_LBUTTONDBLCLK => group_at(app, pt),
        _ => None,
    };
    if let Some(id) = fold_at {
        let was = listing(app).and_then(|l| l.groups.get(id).map(|g| l.folded.contains(&g.0)));
        set_folded(app, id, was == Some(false));
        FOLD_CLICK.store(true, std::sync::atomic::Ordering::Relaxed);
        return LRESULT(0);
    }
    // A right click on a group's header band (not only its chevron) has its own menu; the list sends no NM_RCLICK there,
    // so it would open nothing, or the folder's menu. Every other empty spot keeps the folder's menu.
    if matches!(msg, WM_RBUTTONDOWN | WM_RBUTTONUP) {
        let mut pt = POINT {
            x: lparam.0 as i16 as i32,
            y: (lparam.0 >> 16) as i16 as i32,
        };
        if let Some(id) = group_at(app, pt) {
            if msg == WM_RBUTTONUP {
                let _ = ClientToScreen(hwnd, &mut pt);
                group_menu(app, id, pt);
            }
            return LRESULT(0);
        }
    }
    // The button's release is ours too: the list would take it for a click on the header and select its group.
    if msg == WM_LBUTTONUP && FOLD_CLICK.swap(false, std::sync::atomic::Ordering::Relaxed) {
        return LRESULT(0);
    }
    if msg == WM_LBUTTONDOWN && (*app).views.view == views::View::Details {
        let pt = POINT {
            x: lparam.0 as i16 as i32,
            y: (lparam.0 >> 16) as i16 as i32,
        };
        let mut ht = LVHITTESTINFO {
            pt,
            ..Default::default()
        };
        SendMessageW(
            hwnd,
            LVM_SUBITEMHITTEST,
            None,
            Some(LPARAM(&mut ht as *mut _ as isize)),
        );
        let selected = ht.iItem >= 0
            && SendMessageW(
                hwnd,
                LVM_GETITEMSTATE,
                Some(WPARAM(ht.iItem as usize)),
                Some(LPARAM(LVIS_SELECTED.0 as isize)),
            )
            .0 != 0;
        if ht.iItem >= 0 && ht.iSubItem > 0 && !selected {
            SendMessageW(
                hwnd,
                LVM_SETEXTENDEDLISTVIEWSTYLE,
                Some(WPARAM(full)),
                Some(LPARAM(0)),
            );
            SetTimer(Some(hwnd), MARQUEE_TIMER, 1, None);
            let r = DefSubclassProc(hwnd, msg, wparam, lparam);
            let _ = KillTimer(Some(hwnd), MARQUEE_TIMER);
            SendMessageW(
                hwnd,
                LVM_SETEXTENDEDLISTVIEWSTYLE,
                Some(WPARAM(full)),
                Some(LPARAM(full as isize)),
            );
            // Where the button came up: the last message the ListView's mouse loop took.
            let up = GetMessagePos();
            let mut down = pt;
            let _ = ClientToScreen(hwnd, &mut down);
            let dragged = (up as i16 as i32 - down.x).abs() > theme::system_metric(hwnd, SM_CXDRAG)
                || ((up >> 16) as i16 as i32 - down.y).abs()
                    > theme::system_metric(hwnd, SM_CYDRAG);
            if dragged {
                return r;
            }
            // The ListView's click handling waits for a button-up; the first pass took the real one.
            let mut queued = MSG::default();
            if !PeekMessageW(
                &mut queued,
                Some(hwnd),
                WM_LBUTTONUP,
                WM_LBUTTONUP,
                PM_NOREMOVE,
            )
            .as_bool()
            {
                let _ = PostMessageW(
                    Some(hwnd),
                    WM_LBUTTONUP,
                    WPARAM(
                        wparam.0 & !(windows::Win32::System::SystemServices::MK_LBUTTON.0 as usize),
                    ),
                    lparam,
                );
            }
            return DefSubclassProc(hwnd, msg, wparam, lparam);
        }
    }
    if msg == WM_MOUSEMOVE {
        crate::panes::set_hover(app, hover_row);
    } else if msg == WM_MOUSELEAVE {
        crate::panes::stop_hover(app);
    } else if msg == WM_MOUSEWHEEL {
        if wparam.0 & windows::Win32::System::SystemServices::MK_CONTROL.0 as usize != 0 {
            views::on_ctrl_wheel(app, (wparam.0 >> 16) as i16);
            return LRESULT(0);
        }
        crate::panes::stop_hover(app);
    }
    let r = DefSubclassProc(hwnd, msg, wparam, lparam);
    if msg == WM_SIZE {
        views::set_tile_info(app, hwnd);
    }
    theme::card_message(
        hwnd,
        msg,
        (*(data as *mut App)).theme.background,
        (*(data as *mut App)).theme.contrast.is_none(),
    );
    r
}

/// A message for the other pane's list while it cannot become the focused one: its drop hook and drop mark, else the
/// ListView's own handling.
unsafe fn other_list_message(
    app: *mut App,
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_APP + 0x63 {
        return drop_hook(app, hwnd, wparam, lparam);
    }
    if matches!(
        msg,
        WM_VSCROLL | WM_HSCROLL | WM_MOUSEWHEEL | WM_MOUSEHWHEEL | LVM_SCROLL
    ) {
        set_drop_row_of(app, hwnd, None);
    }
    let r = DefSubclassProc(hwnd, msg, wparam, lparam);
    if msg == WM_SIZE {
        views::set_tile_info(app, hwnd);
    }
    theme::card_message(
        hwnd,
        msg,
        (*app).theme.background,
        (*app).theme.contrast.is_none(),
    );
    r
}

/// A flat header in both themes (the DarkMode header themes are ignored on this Windows build): surface fill,
/// secondary-text labels, no dividers or bottom line; a hovered column gets the neutral row tint.
unsafe fn draw_header(app: *mut App, list: HWND, nm: &NMCUSTOMDRAW) -> u32 {
    let t = &(*app).theme;
    let fill = |r: &RECT, c: u32| {
        let b = CreateSolidBrush(COLORREF(c));
        FillRect(nm.hdc, r, b);
        let _ = DeleteObject(b.into());
    };
    let header = nm.hdr.hwndFrom;
    let dpi = GetDpiForWindow(header) as i32;
    match nm.dwDrawStage {
        CDDS_PREPAINT => {
            fill(&nm.rc, t.surface);
            CDRF_NOTIFYITEMDRAW | CDRF_NOTIFYPOSTPAINT
        }
        CDDS_ITEMPREPAINT => {
            let r = nm.rc;
            fill(&r, t.surface);
            let hot = windows::Win32::UI::WindowsAndMessaging::GetPropW(header, HEADER_HOT).0
                as usize
                == nm.dwItemSpec + 1
                || nm.uItemState.0 & CDIS_HOT.0 != 0;
            if hot {
                let hr = ui::row_highlight_rect(r, r, dpi as u32, false);
                let hover = theme::row_fill(t, t.surface, false, true, None);
                theme::paint_row_fill(nm.hdc, &hr, t, t.surface, hover, false, true, dpi as u32);
            }
            let mut buf = [0u16; 260];
            let mut hi = HDITEMW {
                mask: HDI_TEXT | HDI_FORMAT,
                pszText: PWSTR(buf.as_mut_ptr()),
                cchTextMax: buf.len() as i32,
                ..Default::default()
            };
            SendMessageW(
                header,
                HDM_GETITEMW,
                Some(WPARAM(nm.dwItemSpec)),
                Some(LPARAM(&mut hi as *mut _ as isize)),
            );
            let len = buf.iter().position(|&c| c == 0).unwrap_or(0);
            SetBkMode(nm.hdc, TRANSPARENT);
            let sorted = hi.fmt.0 & (HDF_SORTUP.0 | HDF_SORTDOWN.0) != 0;
            SetTextColor(
                nm.hdc,
                COLORREF(if sorted { t.text } else { t.secondary_text }),
            );
            let lfont = HFONT(SendMessageW(list, WM_GETFONT, None, None).0 as *mut c_void);
            let old_font = SelectObject(nm.hdc, semibold(lfont).into());
            let p = crate::layout::HEADER_PAD_DIP * dpi / 96;
            // The filter's glyph at the trailing edge: always on a filtered column, on a hovered one where a click
            // would open the filter (`filter_zone`).
            let filter_glyph = dual::pane_of(app, list)
                .and_then(|p| nav::listing_of(app, p.tab))
                .filter(|l| nav::filterable(l))
                .and_then(|l| {
                    let filtered = l
                        .columns
                        .get(nm.dwItemSpec)
                        .is_some_and(|c| l.filters.iter().any(|f| f.0 == c.index));
                    let filterable = l
                        .columns
                        .get(nm.dwItemSpec)
                        .is_some_and(|c| crate::own_cols::sortable(c.index));
                    if filtered {
                        Some('\u{E71C}')
                    } else {
                        (hot && filterable && filter_zone(r.left, r.right, dpi).is_some())
                            .then_some('\u{E70D}')
                    }
                });
            let room = if filter_glyph.is_some() {
                crate::layout::HEADER_FILTER_SLOT_DIP * dpi / 96
            } else {
                0
            };
            // The first heading starts where the names do, past the icon (and the check box).
            let lead = if nm.dwItemSpec == 0 {
                let tab = dual::pane_of(app, list).map_or((*app).active, |p| p.tab);
                name_offset(list, dpi, name_gap_px(app, tab, dpi as u32))
            } else {
                p
            };
            let right_aligned = hi.fmt.0 & HDF_RIGHT.0 != 0;
            let slot = if sorted {
                crate::layout::HEADER_SORT_SLOT_DIP * dpi / 96
            } else {
                0
            };
            let mut tr = RECT {
                left: r.left + lead,
                right: (r.right - p - room).max(r.left + lead),
                ..r
            };
            // The sort mark's slot is kept before the title is shortened: after a leading-aligned title, before a
            // trailing-aligned one.
            if right_aligned {
                tr.left = (tr.left + slot).min(tr.right);
            } else {
                tr.right = (tr.right - slot).max(tr.left);
            }
            let align = if right_aligned {
                DT_RIGHT
            } else {
                Default::default()
            };
            let f = crate::rtl::text(
                nm.hdc,
                &buf[..len],
                DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS | DT_NOPREFIX | align,
            );
            let mut measured = RECT {
                left: 0,
                top: 0,
                right: tr.right - tr.left,
                bottom: 0,
            };
            DrawTextW(
                nm.hdc,
                &mut buf[..len],
                &mut measured,
                f | windows::Win32::Graphics::Gdi::DT_CALCRECT,
            );
            DrawTextW(nm.hdc, &mut buf[..len], &mut tr, f);
            SelectObject(nm.hdc, old_font);
            if sorted {
                let w = (measured.right - measured.left).min(tr.right - tr.left);
                let gl = if right_aligned {
                    tr.right - w - slot
                } else {
                    tr.left + w + 6 * dpi / 96
                };
                let mut glyph = [if hi.fmt.0 & HDF_SORTUP.0 != 0 {
                    0xE70E
                } else {
                    0xE70D
                }];
                let font = theme::icon_font(dpi as u32, 10);
                let old = SelectObject(nm.hdc, font.into());
                SetTextColor(nm.hdc, COLORREF(t.accent));
                let mut gr = RECT {
                    left: gl,
                    right: gl + slot - 4 * dpi / 96 * i32::from(right_aligned),
                    ..r
                };
                if t.contrast.is_some()
                    || !crate::line_icons::draw(
                        nm.hdc,
                        glyph[0] as u32,
                        &gr,
                        10 * dpi / 96,
                        t.accent,
                    )
                {
                    DrawTextW(
                        nm.hdc,
                        &mut glyph,
                        &mut gr,
                        DT_SINGLELINE | DT_VCENTER | DT_CENTER | DT_NOPREFIX,
                    );
                }
                SelectObject(nm.hdc, old);
                let _ = DeleteObject(font.into());
            }
            if let Some(g) = filter_glyph {
                let font = theme::icon_font(dpi as u32, 10);
                let old = SelectObject(nm.hdc, font.into());
                let zone = RECT {
                    left: (r.right - 20 * dpi / 96).max(r.left),
                    ..r
                };
                let mut bounds = RECT {
                    right: zone.right - 2 * dpi / 96,
                    ..zone
                };
                let ink = if g == '\u{E71C}' && t.contrast.is_none() {
                    t.accent
                } else {
                    t.secondary_text
                };
                SetTextColor(nm.hdc, COLORREF(ink));
                if t.contrast.is_some()
                    || !crate::line_icons::draw(nm.hdc, g as u32, &bounds, 10 * dpi / 96, ink)
                {
                    DrawTextW(
                        nm.hdc,
                        &mut [g as u16],
                        &mut bounds,
                        DT_SINGLELINE | DT_VCENTER | DT_CENTER | DT_NOPREFIX,
                    );
                }
                SelectObject(nm.hdc, old);
                let _ = DeleteObject(font.into());
            }
            CDRF_SKIPDEFAULT
        }
        CDDS_POSTPAINT => {
            // The area right of the last column.
            let n = SendMessageW(header, HDM_GETITEMCOUNT, None, None).0.max(0) as usize;
            let mut right = 0;
            for i in 0..n {
                let mut r = RECT::default();
                SendMessageW(
                    header,
                    HDM_GETITEMRECT,
                    Some(WPARAM(i)),
                    Some(LPARAM(&mut r as *mut _ as isize)),
                );
                right = right.max(r.right);
            }
            fill(
                &RECT {
                    left: right,
                    ..nm.rc
                },
                t.surface,
            );
            // The header covers the card's top corners.
            if let Ok(list) = GetParent(header) {
                theme::paint_card_corners(list, header, nm.hdc, t.background);
            }
            CDRF_DODEFAULT
        }
        _ => CDRF_DODEFAULT,
    }
}

pub(crate) unsafe fn selected_indices(list: HWND) -> Vec<usize> {
    let mut out = Vec::new();
    let mut i: isize = -1;
    loop {
        i = SendMessageW(
            list,
            LVM_GETNEXTITEM,
            Some(WPARAM(i as usize)),
            Some(LPARAM(LVNI_SELECTED as isize)),
        )
        .0;
        if i < 0 {
            break;
        }
        out.push(i as usize);
    }
    out
}

/// `index == usize::MAX` applies to every item.
pub(crate) unsafe fn set_item_state(
    list: HWND,
    index: usize,
    state: LIST_VIEW_ITEM_STATE_FLAGS,
    mask: LIST_VIEW_ITEM_STATE_FLAGS,
) {
    let lvi = LVITEMW {
        state,
        stateMask: mask,
        ..Default::default()
    };
    SendMessageW(
        list,
        LVM_SETITEMSTATE,
        Some(WPARAM(index)),
        Some(LPARAM(&lvi as *const _ as isize)),
    );
}

/// The row Explorer selects after a delete: the one that took the first deleted row's place, or the last row.
pub(crate) fn row_after_delete(first_gone: usize, len: usize) -> Option<usize> {
    (len > 0).then(|| first_gone.min(len - 1))
}

/// Selects and focuses `row_after_delete`'s row (the list already holds the `len` rows left).
pub(crate) unsafe fn select_after_delete(list: HWND, first_gone: usize, len: usize) {
    if let Some(i) = row_after_delete(first_gone, len) {
        let both = LIST_VIEW_ITEM_STATE_FLAGS(LVIS_SELECTED.0 | LVIS_FOCUSED.0);
        set_item_state(list, i, both, both);
        SendMessageW(list, LVM_SETSELECTIONMARK, None, Some(LPARAM(i as isize)));
        SendMessageW(list, LVM_ENSUREVISIBLE, Some(WPARAM(i)), Some(LPARAM(0)));
    }
}

unsafe fn copy_text(text: &str, dst: PWSTR, max: i32) {
    if dst.is_null() || max <= 0 {
        return;
    }
    let buf = std::slice::from_raw_parts_mut(dst.0, max as usize);
    let mut n = 0;
    for (d, c) in buf[..max as usize - 1].iter_mut().zip(text.encode_utf16()) {
        *d = c;
        n += 1;
    }
    buf[n] = 0;
}

#[cfg(test)]
#[path = "list_tests.rs"]
mod tests;

//! Filebox-only native popup adapter. USER32 tracks the HMENU; only the known
//! items backed by this synchronous session are measured and painted here.
//! Mixed Shell menus never enter this module.
use std::cell::Cell;
use std::collections::HashMap;
use std::ffi::c_void;
use std::mem::size_of;

use fm_core::settings::Theme;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::Accessibility::{MSAA_MENU_SIG, MSAAMENUINFO};
use windows::Win32::UI::Controls::{
    DRAWITEMSTRUCT,
    MEASUREITEMSTRUCT,
    ODS_CHECKED,
    ODS_DISABLED,
    ODS_GRAYED,
    ODS_NOACCEL,
    ODS_SELECTED,
    ODT_MENU,
};
use windows::Win32::UI::HiDpi::SystemParametersInfoForDpi;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{BOOL, PWSTR};

use crate::layout::{Density, MenuMeasure, MenuPlan, MenuTokens, Rect};
use crate::theme;
use crate::ui::Entry;

const MAX_ITEMS: usize = 2048;
const MAX_DEPTH: usize = 16;

/// Native menu IDs are either unchanged text-popup IDs or the existing OWN_FIRST offset.
/// Separators and disabled headings remain distinct, including their native flags.
struct Spec<'a> {
    id: u32,
    text: &'a str,
    glyph: u16,
    line: u32,
    enabled: bool,
    checked: bool,
    separator: bool,
    children: Vec<Spec<'a>>,
}

fn entry_specs<'a>(entries: &'a [Entry], depth: usize, count: &mut usize) -> Option<Vec<Spec<'a>>> {
    if depth > MAX_DEPTH || entries.len() > MAX_ITEMS.saturating_sub(*count) {
        return None;
    }
    *count += entries.len();
    entries
        .iter()
        .map(|e| {
            let separator = e.id == 0 && e.sub.is_empty();
            let id = if separator || !e.sub.is_empty() {
                0
            } else {
                u32::try_from(e.id).ok()?.checked_add(fm_core::menu::OWN_FIRST)?
            };
            Some(Spec {
                id,
                text: &e.text,
                glyph: e.glyph,
                line: crate::line_icons::menu_glyph(e.id, e.glyph),
                enabled: e.enabled && !separator,
                checked: e.checked,
                separator,
                children: if e.sub.is_empty() {
                    Vec::new()
                } else {
                    entry_specs(&e.sub, depth + 1, count)?
                },
            })
        })
        .collect()
}

fn text_specs<'a>(entries: &'a [(usize, String)], checked: &[usize]) -> Option<Vec<Spec<'a>>> {
    if entries.len() > MAX_ITEMS {
        return None;
    }
    entries
        .iter()
        .map(|(id, text)| {
            let heading = *id == usize::MAX;
            Some(Spec {
                id: if heading { 0 } else { u32::try_from(*id).ok()? },
                text,
                glyph: 0,
                line: 0,
                enabled: !heading && *id != 0,
                checked: checked.contains(id),
                separator: *id == 0,
                children: Vec::new(),
            })
        })
        .collect()
}

/// Remove mnemonic markup from measurement/accessibility text; keep the raw
/// label for DrawText's mnemonic underline. A doubled ampersand is literal.
fn label_and_key(label: &str) -> (String, Option<char>) {
    let mut out = String::new();
    let mut chars = label.chars();
    let mut key = None;
    while let Some(c) = chars.next() {
        if c == '&' {
            if let Some(next) = chars.next() {
                if next != '&' && key.is_none() {
                    key = Some(next);
                }
                out.push(next);
            } else {
                out.push(c);
            }
        } else {
            out.push(c);
        }
    }
    (out, key)
}

fn labels(text: &str) -> (&str, &str) {
    text.split_once('\t').unwrap_or((text, ""))
}

/// `MSAAMENUINFO` must be the first member of stable, individually allocated
/// item data. The backing UTF-16 text lives until after DestroyMenu.
#[repr(C)]
struct Item {
    msaa: MSAAMENUINFO,
    _accessible: Vec<u16>,
    label: String,
    shortcut: String,
    mnemonic: Option<char>,
    initial: Option<char>,
    menu: HMENU,
    pos: u32,
    enabled: bool,
    separator: bool,
    glyph: u16,
    line: u32,
    plan: MenuPlan,
}

struct Menu(HMENU);
impl Drop for Menu {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            let _ = unsafe { DestroyMenu(self.0) };
        }
    }
}
impl Menu {
    fn transfer(mut self) -> HMENU {
        let h = self.0;
        self.0 = HMENU::default();
        h
    }
}
struct Font(HFONT);
impl Drop for Font {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            let _ = unsafe { DeleteObject(self.0.into()) };
        }
    }
}
struct Brush(HBRUSH);
impl Drop for Brush {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            let _ = unsafe { DeleteObject(self.0.into()) };
        }
    }
}
struct Dc(HDC);
impl Drop for Dc {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            let _ = unsafe { DeleteDC(self.0) };
        }
    }
}

struct Session {
    owner: HWND,
    tokens: MenuTokens,
    line: i32,
    dpi: u32,
    work: RECT,
    font: Font,
    icon_font: Font,
    brush: Brush,
    palette: Theme,
    line_icons: bool,
    items: HashMap<usize, Box<Item>>,
}

thread_local! { static ACTIVE: Cell<*const Session> = const { Cell::new(std::ptr::null()) }; }
struct Active;
impl Drop for Active {
    fn drop(&mut self) {
        ACTIVE.set(std::ptr::null());
    }
}

fn active() -> bool {
    ACTIVE.with(|p| !p.get().is_null())
}

/// Accessibility policy: fail safely to an ordinary, native text/bitmap menu.
pub(crate) fn native_required() -> bool {
    if theme::high_contrast_on() {
        return true;
    }
    unsafe {
        let mut screen_reader = BOOL(0);
        SystemParametersInfoW(
            SPI_GETSCREENREADER,
            0,
            Some(&mut screen_reader as *mut _ as *mut c_void),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
        .is_err()
            || screen_reader.as_bool()
    }
}

impl Session {
    unsafe fn new(owner: HWND, point: POINT, density: Density, palette: &Theme) -> Option<Self> {
        if native_required() || active() || palette.contrast.is_some() {
            return None;
        }
        let dpi = theme::point_dpi(point, owner);
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if !GetMonitorInfoW(MonitorFromPoint(point, MONITOR_DEFAULTTONEAREST), &mut info).as_bool()
        {
            return None;
        }
        let mut ncm = NONCLIENTMETRICSW {
            cbSize: size_of::<NONCLIENTMETRICSW>() as u32,
            ..Default::default()
        };
        SystemParametersInfoForDpi(
            SPI_GETNONCLIENTMETRICS.0,
            ncm.cbSize,
            Some(&mut ncm as *mut _ as *mut c_void),
            0,
            dpi,
        )
        .ok()?;
        let font = Font(CreateFontIndirectW(&ncm.lfMenuFont));
        if font.0.is_invalid() {
            return None;
        }
        let dc = Dc(CreateCompatibleDC(None));
        if dc.0.is_invalid() {
            return None;
        }
        let old = SelectObject(dc.0, font.0.into());
        if old.is_invalid() {
            return None;
        }
        let mut tm = TEXTMETRICW::default();
        let ok = GetTextMetricsW(dc.0, &mut tm).as_bool();
        SelectObject(dc.0, old);
        if !ok || tm.tmHeight <= 0 {
            return None;
        }
        let icon_font = Font(theme::icon_font(dpi, 14));
        if icon_font.0.is_invalid() {
            return None;
        }
        let brush = Brush(CreateSolidBrush(COLORREF(palette.surface)));
        if brush.0.is_invalid() {
            return None;
        }
        Some(Self {
            owner,
            tokens: MenuTokens::at(dpi, density),
            line: tm.tmHeight + tm.tmExternalLeading,
            dpi,
            work: info.rcWork,
            font,
            icon_font,
            brush,
            palette: palette.clone(),
            line_icons: theme::menu_line_icons(),
            items: HashMap::new(),
        })
    }

    unsafe fn build(&mut self, specs: &[Spec<'_>], dc: HDC) -> Option<Menu> {
        let measures = specs
            .iter()
            .map(|e| {
                let (label, shortcut) = labels(e.text);
                Some(MenuMeasure {
                    label: measure(dc, &label_and_key(label).0)?,
                    shortcut: measure(dc, shortcut)?,
                    check: e.checked,
                    icon: e.glyph != 0,
                    arrow: !e.children.is_empty(),
                })
            })
            .collect::<Option<Vec<_>>>()?;
        let plan = MenuPlan::solve(
            self.tokens,
            self.line,
            self.work.right - self.work.left,
            &measures,
        )?;
        let h = Menu(CreatePopupMenu().ok()?);
        // Native placement/scrolling stays in USER32; keep its border allowance.
        let cy = (self.work.bottom - self.work.top - 2 * self.tokens.icon).max(self.tokens.minimum);
        let mi = MENUINFO {
            cbSize: size_of::<MENUINFO>() as u32,
            fMask: MIM_STYLE | MIM_MAXHEIGHT | MIM_BACKGROUND,
            dwStyle: MNS_NOCHECK,
            cyMax: cy as u32,
            hbrBack: self.brush.0,
            ..Default::default()
        };
        SetMenuInfo(h.0, &mi).ok()?;
        for (pos, spec) in specs.iter().enumerate() {
            let sub = if spec.children.is_empty() {
                None
            } else {
                Some(self.build(&spec.children, dc)?)
            };
            let (label, shortcut) = labels(spec.text);
            let (spoken, key) = label_and_key(label);
            let mut accessible: Vec<u16> = spoken.encode_utf16().chain(Some(0)).collect();
            let msaa = MSAAMENUINFO {
                dwMSAASignature: MSAA_MENU_SIG as u32,
                cchWText: (accessible.len() - 1) as u32,
                pszWText: PWSTR(accessible.as_mut_ptr()),
            };
            let item = Box::new(Item {
                msaa,
                _accessible: accessible,
                label: label.to_owned(),
                shortcut: shortcut.to_owned(),
                mnemonic: key,
                initial: spoken.chars().find(|c| !c.is_whitespace()),
                menu: h.0,
                pos: pos as u32,
                enabled: spec.enabled,
                separator: spec.separator,
                glyph: spec.glyph,
                line: spec.line,
                plan,
            });
            let ptr = (&*item as *const Item) as usize;
            let mut text: Vec<u16> = spec.text.encode_utf16().chain(Some(0)).collect();
            let mut mask = MIIM_FTYPE | MIIM_STATE | MIIM_ID | MIIM_DATA;
            if !spec.separator {
                mask |= MIIM_STRING;
            }
            if sub.is_some() {
                mask |= MIIM_SUBMENU;
            }
            let info = MENUITEMINFOW {
                cbSize: size_of::<MENUITEMINFOW>() as u32,
                fMask: mask,
                fType: MFT_OWNERDRAW
                    | if spec.separator {
                        MFT_SEPARATOR
                    } else {
                        MFT_STRING
                    },
                fState: (if spec.enabled {
                    MFS_ENABLED
                } else {
                    MFS_DISABLED
                }) | if spec.checked {
                    MFS_CHECKED
                } else {
                    MFS_UNCHECKED
                },
                wID: spec.id,
                hSubMenu: sub.as_ref().map_or(HMENU::default(), |m| m.0),
                dwItemData: ptr,
                dwTypeData: PWSTR(text.as_mut_ptr()),
                cch: (text.len() - 1) as u32,
                ..Default::default()
            };
            InsertMenuItemW(h.0, pos as u32, true, &info).ok()?;
            if let Some(child) = sub {
                let _ = child.transfer();
            }
            self.items.insert(ptr, item);
            // Keep text-query clients (including native menu inspection and
            // accessibility tooling) working on this Windows build. If
            // USER32 did not retain the command string, use the native menu
            // rather than present an inaccessible or ambiguous custom row.
            if !spec.separator && text.len() > 1 {
                let mut actual = vec![0u16; text.len()];
                let n = GetMenuStringW(h.0, pos as u32, Some(&mut actual), MF_BYPOSITION);
                if n < 0 || n as usize != text.len() - 1 || actual != text {
                    return None;
                }
            }
        }
        Some(h)
    }

    unsafe fn run(
        mut self,
        specs: &[Spec<'_>],
        track: impl FnOnce(HMENU) -> usize,
    ) -> Option<usize> {
        let dc = Dc(CreateCompatibleDC(None));
        if dc.0.is_invalid() {
            return None;
        }
        let old = SelectObject(dc.0, self.font.0.into());
        if old.is_invalid() {
            return None;
        }
        let menu = self.build(specs, dc.0);
        SelectObject(dc.0, old);
        let menu = menu?;
        // Native tracking is synchronous, but pumps messages. Nested Filebox
        // menu attempts use native fallback; no reference escapes the scope.
        if active() {
            return None;
        }
        ACTIVE.set(&self);
        let _active = Active;
        let chosen = track(menu.0);
        drop(_active);
        drop(menu);
        Some(chosen)
    }

    unsafe fn draw(&self, item: &Item, d: &DRAWITEMSTRUCT) {
        let dc = d.hDC;
        let r = d.rcItem;
        let saved = SaveDC(dc);
        if saved == 0 {
            return;
        }
        let _ = IntersectClipRect(dc, r.left, r.top, r.right, r.bottom);
        let _ = FillRect(dc, &r, self.brush.0);
        if item.separator {
            let t = self.tokens;
            let y = r.top + (r.bottom - r.top) / 2;
            let left = (r.left + t.inset_x + t.pad_x).min(r.right);
            let right = (r.right - t.inset_x - t.pad_x).max(left);
            if y < r.bottom {
                fill(
                    dc,
                    RECT {
                        left,
                        top: y,
                        right,
                        bottom: (y + t.hairline).min(r.bottom),
                    },
                    self.palette.border,
                );
            }
            let _ = RestoreDC(dc, saved);
            return;
        }
        let disabled = d.itemState.0 & ODS_DISABLED.0 != 0
            || d.itemState.0 & ODS_GRAYED.0 != 0
            || !item.enabled;
        let selected = d.itemState.0 & ODS_SELECTED.0 != 0 && !disabled;
        let layout = GetLayout(dc);
        let mirrored =
            fm_core::i18n::is_rtl() && (layout == u32::MAX || layout & LAYOUT_RTL.0 == 0);
        let row = item.plan.row(Rect::from_edges(r.left, r.top, r.right, r.bottom), mirrored);
        if selected {
            let color = theme::blend(self.palette.surface, self.palette.text, 0.10);
            theme::fill_round(
                dc,
                &native(row.highlight),
                color,
                theme::card_radius(self.dpi),
            );
        }
        let ink = if disabled {
            self.palette.secondary_text
        } else {
            self.palette.text
        };
        SelectObject(dc, self.font.0.into());
        SetBkMode(dc, TRANSPARENT);
        SetTextColor(dc, COLORREF(ink));
        if d.itemState.0 & ODS_CHECKED.0 != 0 && row.check.w > 0 {
            self.draw_mark(dc, row.check, ink);
        }
        if item.glyph != 0 && row.icon.w > 0 {
            let bounds = native(row.icon);
            if !self.line_icons
                || !crate::line_icons::draw(dc, item.line, &bounds, self.tokens.icon, ink)
            {
                SelectObject(dc, self.icon_font.0.into());
                let mut g = [item.glyph];
                let mut bounds = bounds;
                let _ = DrawTextW(
                    dc,
                    &mut g,
                    &mut bounds,
                    DT_CENTER | DT_VCENTER | DT_SINGLELINE,
                );
                SelectObject(dc, self.font.0.into());
            }
        }
        let label_align = if mirrored { DT_RIGHT } else { DT_LEFT };
        let accelerator_align = if mirrored { DT_LEFT } else { DT_RIGHT };
        let hide = if d.itemState.0 & ODS_NOACCEL.0 != 0 {
            DT_HIDEPREFIX
        } else {
            DRAW_TEXT_FORMAT(0)
        };
        if row.label.w > 0 {
            theme::draw_text(
                dc,
                &item.label,
                &mut native(row.label),
                DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS | label_align | hide,
            );
        }
        if row.shortcut.w > 0 {
            SetTextColor(dc, COLORREF(self.palette.secondary_text));
            theme::draw_text(
                dc,
                &item.shortcut,
                &mut native(row.shortcut),
                DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS | DT_NOPREFIX | accelerator_align,
            );
        }
        // USER32 paints its native submenu indicator. Its trailing zone was
        // reserved by the shared plan; never paint a competing arrow.
        let _ = RestoreDC(dc, saved);
    }

    unsafe fn draw_mark(&self, dc: HDC, rect: Rect, color: u32) {
        let bounds = native(rect);
        let d = (self.tokens.icon / 4).max(2);
        let x = (bounds.left + bounds.right) / 2;
        let y = (bounds.top + bounds.bottom) / 2;
        let pen = CreatePen(PS_SOLID, (self.tokens.icon / 9).max(1), COLORREF(color));
        if pen.is_invalid() {
            return;
        }
        let old = SelectObject(dc, pen.into());
        if !old.is_invalid() {
            let _ = MoveToEx(dc, x - d, y, None);
            let _ = LineTo(dc, x - d / 3, y + d);
            let _ = LineTo(dc, x + d, y - d);
            SelectObject(dc, old);
        }
        let _ = DeleteObject(pen.into());
    }

    unsafe fn mnemonic(&self, menu: HMENU, ch: char) -> Option<LRESULT> {
        let mut items: Vec<_> = self
            .items
            .values()
            .filter(|i| i.menu == menu && !i.separator && i.enabled)
            .collect();
        if items.is_empty() {
            return None;
        }
        items.sort_by_key(|i| i.pos);
        let eq = |a: char| a.to_lowercase().eq(ch.to_lowercase());
        let mut found: Vec<_> =
            items.iter().copied().filter(|i| i.mnemonic.is_some_and(eq)).collect();
        if found.is_empty() {
            found = items
                .iter()
                .copied()
                .filter(|i| i.mnemonic.is_none() && i.initial.is_some_and(eq))
                .collect();
        }
        let first = *found.first()?;
        let highlighted = items
            .iter()
            .find(|i| GetMenuState(menu, i.pos, MF_BYPOSITION) & MF_HILITE.0 != 0)
            .map(|i| i.pos);
        let chosen = highlighted
            .and_then(|h| found.iter().find(|i| i.pos > h))
            .copied()
            .unwrap_or(first);
        let action = if found.len() == 1 {
            MNC_EXECUTE
        } else {
            MNC_SELECT
        };
        Some(LRESULT((chosen.pos as isize) | ((action as isize) << 16)))
    }
}

fn native(r: Rect) -> RECT {
    RECT {
        left: r.x,
        top: r.y,
        right: r.right(),
        bottom: r.bottom(),
    }
}
unsafe fn fill(dc: HDC, r: RECT, c: u32) {
    let b = Brush(CreateSolidBrush(COLORREF(c)));
    if !b.0.is_invalid() {
        let _ = FillRect(dc, &r, b.0);
    }
}
unsafe fn measure(dc: HDC, s: &str) -> Option<i32> {
    if s.is_empty() {
        return Some(0);
    }
    let v: Vec<u16> = s.encode_utf16().collect();
    let mut size = SIZE::default();
    GetTextExtentPoint32W(dc, &v, &mut size).as_bool().then_some(size.cx.max(0))
}

pub(crate) unsafe fn show_entries(
    owner: HWND,
    point: POINT,
    density: Density,
    palette: &Theme,
    entries: &[Entry],
    track: impl FnOnce(HMENU) -> usize,
) -> Option<usize> {
    let specs = entry_specs(entries, 0, &mut 0)?;
    Session::new(owner, point, density, palette)?.run(&specs, track)
}
pub(crate) unsafe fn show_text(
    owner: HWND,
    point: POINT,
    density: Density,
    palette: &Theme,
    entries: &[(usize, String)],
    checked: &[usize],
    track: impl FnOnce(HMENU) -> usize,
) -> Option<usize> {
    let specs = text_specs(entries, checked)?;
    Session::new(owner, point, density, palette)?.run(&specs, track)
}

/// The main WndProc calls this before the Shell menu adapter. Only known
/// item data is dereferenced; menus from other providers pass through.
pub(crate) unsafe fn handle_message(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
) -> Option<LRESULT> {
    ACTIVE.with(|p| {
        let session = p.get().as_ref()?;
        if session.owner != hwnd {
            return None;
        }
        match msg {
            WM_MEASUREITEM if wp.0 == 0 => {
                let m = (lp.0 as *mut MEASUREITEMSTRUCT).as_mut()?;
                if m.CtlType != ODT_MENU {
                    return None;
                }
                let item = session.items.get(&m.itemData)?;
                m.itemWidth = item.plan.width as u32;
                m.itemHeight = if item.separator {
                    item.plan.tokens.group
                } else {
                    item.plan.row_height
                } as u32;
                Some(LRESULT(1))
            }
            WM_DRAWITEM if wp.0 == 0 => {
                let d = (lp.0 as *const DRAWITEMSTRUCT).as_ref()?;
                if d.CtlType != ODT_MENU {
                    return None;
                }
                let item = session.items.get(&d.itemData)?;
                session.draw(item, d);
                Some(LRESULT(1))
            }
            WM_MENUCHAR => session.mnemonic(
                HMENU(lp.0 as *mut _),
                char::from_u32((wp.0 & 0xffff) as u32)?,
            ),
            _ => None,
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn mnemonic_markup_preserves_literal_ampersand() {
        assert_eq!(
            label_and_key("&Open && Inspect"),
            ("Open & Inspect".into(), Some('O'))
        );
        assert_eq!(label_and_key("A&&B"), ("A&B".into(), None));
    }
    #[test]
    fn text_and_entry_ids_remain_the_original_semantic_ids() {
        let entries = [
            Entry::new(7, "&Open", 0),
            Entry::sep(),
            Entry::submenu("More", 0, &[(1, "Child".into())], &[1], 10),
        ];
        let v = entry_specs(&entries, 0, &mut 0).unwrap();
        assert_eq!(v[0].id, fm_core::menu::OWN_FIRST + 7);
        assert!(v[1].separator);
        assert_eq!(v[2].children[0].id, fm_core::menu::OWN_FIRST + 11);
        assert!(v[2].children[0].checked);
        let text = [(usize::MAX, "Heading".into()), (7, "Check".into()), (0, String::new())];
        let v = text_specs(&text, &[7]).unwrap();
        assert!(!v[0].enabled && !v[0].separator);
        assert_eq!(v[1].id, 7);
        assert!(v[1].checked);
        assert!(v[2].separator);
    }
    #[test]
    fn native_owned_menu_keeps_ids_states_text_and_measures_its_own_rows() {
        unsafe {
            let theme = Theme::light();
            let font = Font(CreateFontIndirectW(&LOGFONTW {
                lfHeight: -16,
                ..Default::default()
            }));
            let icon_font = Font(theme::icon_font(96, 14));
            let brush = Brush(CreateSolidBrush(COLORREF(theme.surface)));
            assert!(!font.0.is_invalid() && !icon_font.0.is_invalid() && !brush.0.is_invalid());
            let owner = HWND::default();
            let session = Session {
                owner,
                tokens: MenuTokens::at(96, Density::Balanced),
                line: 18,
                dpi: 96,
                work: RECT {
                    left: 0,
                    top: 0,
                    right: 1200,
                    bottom: 900,
                },
                font,
                icon_font,
                brush,
                palette: theme,
                line_icons: true,
                items: HashMap::new(),
            };
            let entries = [
                Entry::new(7, "&Open", 0xE8C7),
                Entry {
                    checked: true,
                    ..Entry::new(8, "Checked", 0)
                },
                Entry::sep(),
                Entry::submenu("Submenu", 0, &[(1, "Child".into())], &[1], 10),
                Entry::new(9, "Disabled", 0).enabled(false),
            ];
            let specs = entry_specs(&entries, 0, &mut 0).unwrap();
            let result = session.run(&specs, |menu| {
                assert_eq!(GetMenuItemCount(Some(menu)), 5);
                let info = |m: HMENU, at: u32| {
                    let mut i = MENUITEMINFOW {
                        cbSize: size_of::<MENUITEMINFOW>() as u32,
                        fMask: MIIM_ID | MIIM_STATE | MIIM_FTYPE | MIIM_DATA,
                        ..Default::default()
                    };
                    GetMenuItemInfoW(m, at, true, &mut i).unwrap();
                    i
                };
                let a = info(menu, 0);
                let b = info(menu, 1);
                let sep = info(menu, 2);
                let child = info(GetSubMenu(menu, 3), 0);
                let disabled = info(menu, 4);
                assert_eq!(a.wID, fm_core::menu::OWN_FIRST + 7);
                assert_eq!(child.wID, fm_core::menu::OWN_FIRST + 11);
                assert!(a.fType.contains(MFT_OWNERDRAW));
                assert!(sep.fType.contains(MFT_SEPARATOR));
                assert!(b.fState.contains(MFS_CHECKED) && child.fState.contains(MFS_CHECKED));
                assert_ne!(disabled.fState.0 & MFS_DISABLED.0, 0);
                let item = &*(a.dwItemData as *const Item);
                assert_eq!(item.msaa.dwMSAASignature, MSAA_MENU_SIG as u32);
                assert_eq!(
                    String::from_utf16_lossy(std::slice::from_raw_parts(
                        item.msaa.pszWText.0,
                        item.msaa.cchWText as usize
                    )),
                    "Open"
                );
                let mut m = MEASUREITEMSTRUCT {
                    CtlType: ODT_MENU,
                    itemData: a.dwItemData,
                    ..Default::default()
                };
                assert_eq!(
                    handle_message(
                        owner,
                        WM_MEASUREITEM,
                        WPARAM(0),
                        LPARAM(&mut m as *mut _ as isize)
                    ),
                    Some(LRESULT(1))
                );
                assert_eq!(m.itemHeight, 32);
                assert_eq!(m.itemWidth, item.plan.width as u32);
                m.itemData = sep.dwItemData;
                assert_eq!(
                    handle_message(
                        owner,
                        WM_MEASUREITEM,
                        WPARAM(0),
                        LPARAM(&mut m as *mut _ as isize)
                    ),
                    Some(LRESULT(1))
                );
                assert_eq!(m.itemHeight, 8);
                m.itemData = 1;
                assert!(
                    handle_message(
                        owner,
                        WM_MEASUREITEM,
                        WPARAM(0),
                        LPARAM(&mut m as *mut _ as isize)
                    )
                    .is_none()
                );
                let key = handle_message(
                    owner,
                    WM_MENUCHAR,
                    WPARAM('o' as usize),
                    LPARAM(menu.0 as isize),
                )
                .unwrap();
                assert_eq!(key.0, (MNC_EXECUTE as isize) << 16);
                // The semantic result remains the original command id.
                a.wID as usize
            });
            assert_eq!(result, Some((fm_core::menu::OWN_FIRST + 7) as usize));
            assert!(!active());
        }
    }
}

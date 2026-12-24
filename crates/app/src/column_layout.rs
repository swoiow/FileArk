//! Win32 measurement adapter. layout::solve_column_widths decides final widths.
//! Keep at most two pane measurements, so resizes do not rescan a folder.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;

use windows::Win32::Foundation::{PROPERTYKEY, SIZE};
use windows::Win32::Graphics::Gdi::{GetDC, GetTextExtentPoint32W, ReleaseDC, SelectObject};
use windows::Win32::UI::Shell::Common::{SHCOLSTATE_TYPE_DATE, SHCOLSTATE_TYPE_INT};
use windows::Win32::UI::Shell::IShellFolder2;
use windows::core::Interface;

use super::*;
use crate::context_menu::TabIdentity;
use crate::layout::{self, ColumnId, ColumnSpec};

#[derive(PartialEq, Eq)]
struct ColumnKey {
    id: u32,
    title: String,
    right_align: bool,
    width_chars: i32,
    kind: i32,
}

impl ColumnKey {
    fn of(c: &Column) -> Self {
        Self {
            id: c.index,
            title: c.title.clone(),
            right_align: c.right_align,
            width_chars: c.width_chars,
            kind: c.kind.0,
        }
    }

    fn matches(&self, c: &Column) -> bool {
        self.id == c.index
            && self.title == c.title
            && self.right_align == c.right_align
            && self.width_chars == c.width_chars
            && self.kind == c.kind.0
    }
}

#[derive(PartialEq, Eq)]
struct Key {
    list: isize,
    count: usize,
    /// Visible-content generation (`Source::content_generation`).
    content: (u64, u64),
    columns: Vec<ColumnKey>,
    font: isize,
    face: String,
    font_size: i32,
    dpi: i32,
    text_scale: u32,
    name_gap: i32,
    extensions: bool,
    checks: bool,
}

struct Cached {
    key: Key,
    tab: TabIdentity,
    specs: Vec<ColumnSpec>, // physical px, independent of viewport
    /// Actual strings already measured in this font. Bounded, shared across
    /// protected columns, and reset with the existing content/font key.
    observed_text: HashMap<String, i32>,
    dirty: bool,
    queued: bool,
}

pub(crate) const TIMER: usize = 18;
const MAX_OBSERVED: usize = 512;
const MAX_OBSERVED_TEXT_BYTES: usize = 128;

thread_local! {
    static CACHE: RefCell<Vec<Cached>> = const { RefCell::new(Vec::new()) };
    static MEASURING: Cell<bool> = const { Cell::new(false) };
    static APPLYING: Cell<bool> = const { Cell::new(false) };
}

struct Measuring;
impl Drop for Measuring {
    fn drop(&mut self) {
        MEASURING.set(false);
    }
}
struct Applying;
impl Drop for Applying {
    fn drop(&mut self) {
        APPLYING.set(false);
    }
}

pub(crate) fn invalidate(list: HWND) {
    CACHE.with(|c| c.borrow_mut().retain(|e| e.key.list != list.0 as isize));
}

unsafe fn identity_for(app: *mut App, tab: usize) -> Option<TabIdentity> {
    let a = &*app;
    a.tabs.get(tab).and_then(TabIdentity::capture)
}

unsafe fn same_tab(app: *mut App, tab: usize, identity: &TabIdentity) -> bool {
    let a = &*app;
    a.tabs.get(tab).is_some_and(|t| identity.matches(t))
}

/// Reacquire the pane by HWND and check the tab's generation after Shell calls.
unsafe fn current(app: *mut App, list: HWND, tab: usize, identity: &TabIdentity) -> bool {
    same_tab(app, tab, identity)
        && dual::pane_of(app, list)
            .is_some_and(|p| p.tab == tab && p.views.view == views::View::Details)
}

unsafe fn roles(app: *mut App, tab: usize, cols: &[Column]) -> Vec<ColumnId> {
    let (shell, search) = match nav::source_of(app, tab) {
        Some(Source::Shell(l)) => (l.folder.folder.cast::<IShellFolder2>().ok(), false),
        Some(Source::Search(_)) => (None, true),
        _ => (None, false),
    };
    cols.iter()
        .enumerate()
        .map(|(pos, col)| {
            if col.index == crate::own_cols::Own::Sha256.index() {
                return ColumnId::Sha256;
            }
            if col.index == crate::own_cols::Own::Color.index() {
                return ColumnId::Color;
            }
            if pos == 0 {
                return ColumnId::Name;
            }
            if let Some(folder) = &shell {
                let mut key = PROPERTYKEY::default();
                if folder.MapColumnToSCID(col.index, &mut key).is_ok() {
                    match (key.fmtid.to_u128(), key.pid) {
                        (0xB725F130_47EF_101A_A5F1_02608C9EEBAC, 12) => return ColumnId::Size,
                        (0x28636AA6_953D_11D2_B5D6_00C04FD918D0, 11) => return ColumnId::Type,
                        (0xB725F130_47EF_101A_A5F1_02608C9EEBAC, 14) => return ColumnId::Date,
                        _ => {}
                    }
                }
            } else if matches!(
                nav::source_of(app, tab),
                Some(Source::Search(_) | Source::Archive(_) | Source::Sftp(_))
            ) {
                return match pos {
                    1 if search => ColumnId::Path,
                    1 => ColumnId::Date,
                    2 => ColumnId::Type,
                    3 => ColumnId::Size,
                    _ => ColumnId::Other,
                };
            }
            if col.kind == SHCOLSTATE_TYPE_DATE {
                ColumnId::Date
            } else if col.kind == SHCOLSTATE_TYPE_INT || col.right_align {
                ColumnId::Numeric
            } else {
                ColumnId::Other
            }
        })
        .collect()
}

unsafe fn measure(
    app: *mut App,
    list: HWND,
    tab: usize,
    force: bool,
    cached_only: bool,
) -> Option<Vec<ColumnSpec>> {
    let src = nav::source_of(app, tab)?;
    let cols = src.columns();
    if cols.is_empty() {
        return Some(Vec::new());
    }
    let identity = identity_for(app, tab)?;
    let count = src.len();
    let dpi = GetDpiForWindow(list).max(96) as i32;
    let font = SendMessageW(list, WM_GETFONT, None, None).0;
    let key = Key {
        list: list.0 as isize,
        count,
        content: src.content_generation(),
        columns: cols.iter().map(ColumnKey::of).collect(),
        font,
        face: (*app).theme.font.clone(),
        font_size: (*app).theme.font_size,
        dpi,
        text_scale: theme::text_scale(),
        name_gap: list::name_gap_px(app, tab, dpi as u32),
        extensions: (*app).profile.show_extensions,
        checks: crate::ui::file_check_slot(list) > 0,
    };
    if !force
        && let Some(specs) = CACHE.with(|c| {
            c.borrow()
                .iter()
                .find(|e| e.key == key && same_tab(app, tab, &e.tab))
                .map(|e| e.specs.clone())
        })
    {
        return Some(specs);
    }
    if cached_only {
        // A deferred observed-width notification is never an instruction to
        // interrogate a different/stale source.
        return None;
    }
    // Shell providers may pump messages, including resize. Never start a
    // nested measurement or hold a RefCell borrow across that boundary.
    if MEASURING.replace(true) {
        return None;
    }
    let _guard = Measuring;
    let roles = roles(app, tab, &cols);
    if !current(app, list, tab, &identity) {
        return None;
    }

    // Text size follows the effective list font. Measurement does not mutate
    // native column widths. Bound work to a representative current sample.
    let mut body = vec![Vec::<i32>::new(); cols.len()];
    let sample = count.min(64);
    for n in 0..sample {
        let i = if sample <= 1 {
            0
        } else {
            n * (count - 1) / (sample - 1)
        };
        for (sub, widths) in body.iter_mut().enumerate() {
            if matches!(roles[sub], ColumnId::Sha256 | ColumnId::Color) {
                // Fixed width below; reading the cell would show pending
                // text and queue automatic hash work as a side effect.
                continue;
            }
            if !current(app, list, tab, &identity)
                || nav::source_of(app, tab).is_none_or(|s| s.column_count() != cols.len())
            {
                return None;
            }
            let mut pane = dual::pane_of(app, list)?;
            let text = source::row_text_in(app, &mut pane, i, sub);
            if !current(app, list, tab, &identity) {
                return None;
            }
            let wide = HSTRING::from(text);
            // LVM_GETSTRINGWIDTH measures one string with the actual list font,
            // unlike LVSCW_AUTOSIZE it never changes column geometry.
            let px = SendMessageW(
                list,
                LVM_GETSTRINGWIDTHW,
                None,
                Some(LPARAM(wide.as_ptr() as isize)),
            )
            .0
            .max(0);
            widths.push(px as i32);
        }
    }
    if !current(app, list, tab, &identity) {
        return None;
    }
    let gdi = GetDC(Some(list));
    if gdi.is_invalid() {
        return None;
    }
    let bold = list::semibold(HFONT(font as *mut c_void));
    let old = SelectObject(gdi, bold.into());
    let mut titles = Vec::with_capacity(cols.len());
    for c in &cols {
        let mut size = SIZE::default();
        let _ = GetTextExtentPoint32W(gdi, &c.title.encode_utf16().collect::<Vec<_>>(), &mut size);
        titles.push(size.cx.max(0));
    }
    SelectObject(gdi, old);
    ReleaseDC(Some(list), gdi);
    // Measure real list-font glyphs. For protected columns reserve the
    // widest digit times the source's own recommended character width as an
    // initial hint (bounded even for an unreliable Shell extension).
    // The observed strings below and at paint time remain authoritative.
    let widest = |chars: &str| {
        chars
            .chars()
            .map(|c| {
                let wide = HSTRING::from(c.to_string());
                SendMessageW(
                    list,
                    LVM_GETSTRINGWIDTHW,
                    None,
                    Some(LPARAM(wide.as_ptr() as isize)),
                )
                .0
                .max(0) as i32
            })
            .max()
            .unwrap_or(0)
    };
    let digit_px = if roles.iter().copied().any(ColumnId::protects_content) {
        widest("0123456789")
    } else {
        0
    };
    // SHA remains independent of the pending placeholder.
    let sha_px = if roles.contains(&ColumnId::Sha256) {
        let glyph = digit_px.max(widest("0123456789abcdef"));
        if glyph > 0 {
            glyph * 64
        } else {
            (theme::font_em() * 0.6 * 64.0 * dpi as f32 / 96.0).ceil() as i32
        }
    } else {
        0
    };
    // A screen-reader/native fallback or high-contrast mode can render the
    // localized label instead of the dot. Reserve its maximum width once,
    // never sample the filesystem or grow on individual label changes.
    let color_px = if roles.contains(&ColumnId::Color) {
        fm_core::tags::ColorLabel::ALL
            .into_iter()
            .map(|label| {
                let wide = HSTRING::from(crate::tags::color_name(Some(label)));
                SendMessageW(
                    list,
                    LVM_GETSTRINGWIDTHW,
                    None,
                    Some(LPARAM(wide.as_ptr() as isize)),
                )
                .0
                .max(0) as i32
            })
            .max()
            .unwrap_or(0)
            .max(10 * dpi / 96)
    } else {
        0
    };
    let logical = |px: i32| ((px.max(0) as i64 * 96 + dpi as i64 - 1) / dpi as i64) as i32;
    // The same Name lead the custom header uses. Empty listings still
    // reserve the icon and selected-only checkbox slot.
    let em = theme::font_em();
    let name_lead = list::name_offset(list, dpi, key.name_gap);
    let pad = layout::details_text_pad_px(dpi as u32);
    let shell = nav::listing_of(app, tab).is_some_and(nav::filterable);
    let mut specs = roles
        .iter()
        .enumerate()
        .map(|(pos, &role)| {
            let lead = if pos == 0 { name_lead } else { pad };
            let filter = shell && crate::own_cols::sortable(cols[pos].index);
            // Reserve sort/filter slots regardless of transient hover or sort
            // order, so labels do not jump or truncate on interaction.
            let header = logical(layout::header_required_width(
                titles[pos],
                if pos == 0 {
                    lead
                } else {
                    layout::HEADER_PAD_DIP * dpi / 96
                },
                dpi,
                true,
                filter,
            ));
            let widths = &mut body[pos];
            widths.sort_unstable();
            let measured = if role == ColumnId::Name && !widths.is_empty() {
                widths[(widths.len() - 1) * 4 / 5]
            } else {
                widths.last().copied().unwrap_or(0)
            };
            let hint = if role.protects_content() {
                digit_px.saturating_mul(cols[pos].width_chars.clamp(0, 32))
            } else {
                0
            };
            let content = if role == ColumnId::Sha256 {
                logical(sha_px + lead + pad)
            } else if role == ColumnId::Color {
                logical(color_px + lead + pad)
            } else {
                logical(measured.max(hint) + lead + pad)
            };
            layout::scale_column(
                layout::column_spec(role, em, header, content, logical(name_lead)),
                dpi,
            )
        })
        .collect::<Vec<_>>();
    if !current(app, list, tab, &identity)
        || GetDpiForWindow(list).max(96) as i32 != key.dpi
        || list::name_gap_px(app, tab, dpi as u32) != key.name_gap
        || nav::source_of(app, tab).is_none_or(|s| s.content_generation() != key.content)
        || nav::source_of(app, tab).is_none_or(|s| {
            s.columns().iter().map(ColumnKey::of).collect::<Vec<_>>() != key.columns
        })
    {
        return None;
    }
    CACHE.with(|c| {
        let mut c = c.borrow_mut();
        // Fit All may refresh its bounded sample, but it must not forget
        // wider strings encountered since that sample in the same content.
        let mut observed_text = HashMap::new();
        if let Some(old) = c.iter_mut().find(|e| e.key == key && same_tab(app, tab, &e.tab)) {
            for (new, old) in specs.iter_mut().zip(&old.specs) {
                layout::protect_width(new, old.min);
            }
            observed_text = std::mem::take(&mut old.observed_text);
        }
        c.retain(|e| e.key.list != key.list);
        if c.len() >= 2 {
            c.remove(0);
        }
        c.push(Cached {
            key,
            tab: identity,
            specs: specs.clone(),
            observed_text,
            dirty: false,
            queued: false,
        });
    });
    Some(specs)
}

/// Measure only protected cell strings which the painter has already fetched,
/// after it revalidated the row and selected the actual font. No Shell calls
/// and no geometry changes while painting. The original bounded measurement
/// cache owns the monotonic width floors and a coalesced deferred update.
pub(crate) unsafe fn observe<'a>(
    app: *mut App,
    list: HWND,
    tab: usize,
    font: isize,
    dpi: i32,
    dc: windows::Win32::Graphics::Gdi::HDC,
    texts: impl Iterator<Item = (usize, &'a str)>,
) {
    if MEASURING.get() || APPLYING.get() {
        return;
    }
    let Some(src) = nav::source_of(app, tab) else {
        return;
    };
    let content = src.content_generation();
    let count = src.len();
    CACHE.with(|cache| {
        let Ok(mut cache) = cache.try_borrow_mut() else {
            return;
        };
        let Some(entry) = cache.iter_mut().find(|e| {
            e.key.list == list.0 as isize
                && e.key.content == content
                && e.key.count == count
                && e.specs.len() == src.column_count()
                && e.key.font == font
                && e.key.dpi == dpi
                && e.key.face == (*app).theme.font
                && e.key.font_size == (*app).theme.font_size
                && e.key.text_scale == theme::text_scale()
                && same_tab(app, tab, &e.tab)
                && match src {
                    Source::Shell(l) => {
                        l.columns.iter().zip(&e.key.columns).all(|(c, k)| k.matches(c))
                    }
                    _ => true,
                }
        }) else {
            return;
        };
        let manual = nav::listing_of(app, tab).map(|l| l.layout.as_slice()).unwrap_or_default();
        for (sub, text) in texts {
            let Some(spec) = entry.specs.get_mut(sub).filter(|s| s.id.protects_content()) else {
                continue;
            };
            if text.is_empty() {
                continue;
            }
            let width = if let Some(&width) = entry.observed_text.get(text) {
                width
            } else {
                let mut size = SIZE::default();
                let wide: Vec<u16> = text.encode_utf16().collect();
                if !GetTextExtentPoint32W(dc, &wide, &mut size).as_bool() {
                    continue;
                }
                let width = size.cx.max(0);
                if text.len() <= MAX_OBSERVED_TEXT_BYTES {
                    if entry.observed_text.len() >= MAX_OBSERVED {
                        entry.observed_text.clear();
                    }
                    entry.observed_text.insert(text.to_string(), width);
                }
                width
            };
            let pad = layout::details_text_pad_px(dpi.max(1) as u32);
            let required = width.saturating_add(2 * pad);
            if layout::protect_width(spec, required)
                && entry
                    .key
                    .columns
                    .get(sub)
                    .is_some_and(|k| !manual.iter().any(|(c, w)| *c == k.id && *w > 0))
            {
                entry.dirty = true;
            }
        }
        if entry.dirty && !entry.queued {
            // No periodic work: only newly discovered readable minima request
            // it. A failed registration leaves it retryable on next paint.
            entry.queued = SetTimer(Some((*app).hwnd), TIMER, 50, None) != 0;
        }
    });
}

/// Consume pending visible-content growth outside custom draw. Never fight a
/// native header drag or a reentrant Shell callback. Stale cache entries
/// cannot trigger a fresh measurement.
pub(crate) unsafe fn on_timer(app: *mut App) {
    let lists = [Some((*app).list), dual::other_list(app)];
    let relevant = |e: &Cached| lists.iter().flatten().any(|h| h.0 as isize == e.key.list);
    if !CACHE.with(|cache| cache.borrow().iter().any(|e| e.dirty && relevant(e))) {
        return;
    }
    if (*app).depth > 1 || !GetCapture().0.is_null() || MEASURING.get() || APPLYING.get() {
        let queued = SetTimer(Some((*app).hwnd), TIMER, 50, None) != 0;
        CACHE.with(|cache| {
            for e in cache.borrow_mut().iter_mut().filter(|e| e.dirty && relevant(e)) {
                e.queued = queued;
            }
        });
        return;
    }
    nav::flush_columns(app);
    for list in [Some((*app).list), dual::other_list(app)].into_iter().flatten() {
        let Some(p) = dual::pane_of(app, list) else {
            continue;
        };
        let tab = p.tab;
        let dirty = CACHE.with(|cache| {
            cache
                .borrow_mut()
                .iter_mut()
                .find(|e| e.key.list == list.0 as isize)
                .is_some_and(|e| {
                    e.queued = false;
                    std::mem::take(&mut e.dirty)
                })
        });
        if dirty {
            // This passes through the original allocation and honors manual
            // modes, but never samples again if its exact cache key differs.
            apply_inner(app, list, tab, false, None, true);
        }
    }
}

/// Current measured Name/Size floors, in logical DIP. Never starts a
/// measurement (the first paint and resize must not synchronously query the
/// shell just to decide whether an auxiliary region can dock).
pub(crate) unsafe fn cached_task_min(
    app: *mut App,
    list: HWND,
    tab: usize,
    m: layout::Metrics,
) -> Option<i32> {
    let source = nav::source_of(app, tab)?;
    let content = source.content_generation();
    let cols = source.columns().iter().map(ColumnKey::of).collect::<Vec<_>>();
    let face = (*app).theme.font.clone();
    let font_size = (*app).theme.font_size;
    let extensions = (*app).profile.show_extensions;
    let text_scale = theme::text_scale();
    let name_gap = list::name_gap_px(app, tab, m.dpi.max(96));
    let checks = crate::ui::file_check_slot(list) > 0;
    CACHE.with(|cache| {
        let cache = cache.borrow();
        let entry = cache.iter().find(|e| {
            let k = &e.key;
            k.list == list.0 as isize
                && k.content == content
                && k.columns == cols
                && k.face == face
                && k.font_size == font_size
                && k.dpi == m.dpi.max(96) as i32
                && k.text_scale == text_scale
                && k.name_gap == name_gap
                && k.extensions == extensions
                && k.checks == checks
                && same_tab(app, tab, &e.tab)
        })?;
        // The live specs already own the header adornments and body padding.
        let name = entry.specs.iter().find(|s| s.id == ColumnId::Name)?;
        let size = entry.specs.iter().find(|s| s.id == ColumnId::Size).map_or(0, |s| s.min);
        Some(m.dip_min(name.min.saturating_add(size)))
    })
}

/// Apply the single solver to the live pane. Explicit Fit All ignores saved
/// widths; regular resize honors manual widths. Fit One fixes all other columns.
pub(crate) unsafe fn apply(
    app: *mut App,
    list: HWND,
    tab: usize,
    force: bool,
    only: Option<usize>,
) -> bool {
    apply_inner(app, list, tab, force, only, false)
}

unsafe fn apply_inner(
    app: *mut App,
    list: HWND,
    tab: usize,
    force: bool,
    only: Option<usize>,
    cached_only: bool,
) -> bool {
    if list == (*app).list && crate::column_browser::enabled(app) {
        return false;
    }
    if APPLYING.replace(true) {
        return false;
    }
    let _applying = Applying;
    let Some(p) = dual::pane_of(app, list) else {
        return false;
    };
    if p.tab != tab || p.views.view != views::View::Details {
        return false;
    }
    let Some(identity) = identity_for(app, tab) else {
        return false;
    };
    let cols = nav::source_of(app, tab).map(Source::columns).unwrap_or_default();
    let saved = nav::listing_of(app, tab).map(|l| l.layout.clone()).unwrap_or_default();
    let all_manual = !force
        && only.is_none()
        && !cols.is_empty()
        && cols.iter().all(|c| saved.iter().any(|(id, w)| *id == c.index && *w > 0));
    let mut specs = if all_manual {
        // No reason to read shell properties for columns a user has fixed.
        cols.iter()
            .map(|_| layout::column_spec(ColumnId::Other, theme::font_em(), 0, 0, 0))
            .collect()
    } else {
        let Some(specs) = measure(app, list, tab, force, cached_only) else {
            return false;
        };
        specs
    };
    if !current(app, list, tab, &identity) {
        return false;
    }
    if cols.len() != specs.len() {
        return false;
    }
    let header = HWND(SendMessageW(list, LVM_GETHEADER, None, None).0 as *mut c_void);
    if SendMessageW(header, HDM_GETITEMCOUNT, None, None).0 != specs.len() as isize {
        return false;
    }
    let dpi = GetDpiForWindow(list).max(96) as i32;
    for (i, spec) in specs.iter_mut().enumerate() {
        let fixed = if let Some(pos) = only {
            (pos != i)
                .then(|| SendMessageW(list, LVM_GETCOLUMNWIDTH, Some(WPARAM(i)), None).0 as i32)
        } else if !force {
            saved
                .iter()
                .find(|(id, w)| *id == cols[i].index && *w > 0)
                .map(|(_, w)| (*w).max(20) * dpi / 96)
        } else {
            None
        };
        if let Some(w) = fixed {
            *spec = layout::fixed_column(*spec, w);
        } else if only.is_some() {
            spec.max = spec.preferred;
        }
    }
    // The client excludes the real scrollbars and outer card margins;
    // per-column padding is already part of the constraints. A first
    // sizing pass can make a scrollbar appear/disappear: solve once more
    // for that actual viewport, rather than subtracting it twice.
    for _ in 0..2 {
        let mut rc = RECT::default();
        let _ = GetClientRect(list, &mut rc);
        let budget = (rc.right - rc.left).max(0);
        let widths = layout::solve_column_widths(&specs, budget);
        for (i, width) in widths.into_iter().enumerate() {
            if !current(app, list, tab, &identity) {
                return false;
            }
            if only.is_none_or(|p| p == i)
                && SendMessageW(list, LVM_GETCOLUMNWIDTH, Some(WPARAM(i)), None).0 != width as isize
            {
                SendMessageW(
                    list,
                    LVM_SETCOLUMNWIDTH,
                    Some(WPARAM(i)),
                    Some(LPARAM(width as isize)),
                );
            }
        }
        let _ = GetClientRect(list, &mut rc);
        if (rc.right - rc.left).max(0) == budget {
            break;
        }
    }
    current(app, list, tab, &identity)
}

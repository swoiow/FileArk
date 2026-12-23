//! FileArk menus: stable semantic IDs, validated layout, and an owned invocation snapshot.
//! Native shell menus remain a separate provider; menu arrangement never grants capabilities.
pub(crate) mod list_provider;
mod preset;
mod settings_editor;
use std::io::Read;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

pub(crate) use settings_editor::edit_settings;
use windows::Win32::System::DataExchange::GetClipboardSequenceNumber;

use crate::source::{self, Source};
use crate::ui::Entry;
use crate::{App, HWND, LPARAM, LVM_GETNEXTITEM, LVNI_FOCUSED, SendMessageW, WPARAM};

/// Shell availability is a property of the provider, not of the preference.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MenuRoute {
    Own,
    Expanded,
    Extended,
}

pub(crate) fn menu_route(
    shell_available: bool,
    collapse_windows_menu: bool,
    shift_mouse: bool,
) -> MenuRoute {
    if !shell_available {
        MenuRoute::Own
    } else if shift_mouse {
        MenuRoute::Extended
    } else if collapse_windows_menu {
        MenuRoute::Own
    } else {
        MenuRoute::Expanded
    }
}

type Contribution = (&'static str, Entry);
const MAX_CONFIG_BYTES: u64 = 64 * 1024;
const TOOLS: &[&str] = &[
    "cmd.copy_path",
    "cmd.copy_sha256",
    "cmd.tags",
    "cmd.remove_tags",
    "cmd.run_as_admin",
    "cmd.copy_to_other",
    "cmd.move_to_other",
];

fn read_file() -> Result<Option<Vec<u8>>, &'static str> {
    let p = rexplorer_core::settings::dir().join("context-menu.ini");
    let f = match std::fs::File::open(p) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err("cannot read file"),
    };
    let mut bytes = Vec::new();
    f.take(MAX_CONFIG_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| "cannot read file")?;
    if bytes.len() as u64 > MAX_CONFIG_BYTES {
        return Err("file too large");
    }
    Ok(Some(bytes))
}

fn load() -> Result<preset::Preset, &'static str> {
    match read_file()? {
        Some(bytes) => preset::Preset::parse(std::str::from_utf8(&bytes).map_err(|_| "not UTF-8")?),
        None => Ok(preset::Preset::default()),
    }
}

fn is_separator(e: &Entry) -> bool {
    e.id == 0 && e.sub.is_empty()
}

fn normalize(entries: Vec<Entry>) -> Vec<Entry> {
    let mut out: Vec<Entry> = Vec::new();
    for e in entries {
        if !is_separator(&e) || out.last().is_some_and(|last| !is_separator(last)) {
            out.push(e);
        }
    }
    if out.last().is_some_and(is_separator) {
        out.pop();
    }
    out
}

fn materialize(
    nodes: Vec<preset::Node>,
    available: &mut std::collections::HashMap<&'static str, Entry>,
) -> Vec<Entry> {
    let mut out = Vec::new();
    for n in nodes {
        match n {
            preset::Node::Action(id) => {
                if let Some(e) = available.remove(id.as_str()) {
                    out.push(e);
                }
            }
            preset::Node::Separator => out.push(Entry::sep()),
            preset::Node::Group { label, items } => {
                let sub = materialize(items, available);
                if !sub.is_empty() {
                    // The label is user data, not an accelerator definition.
                    let mut e = Entry::new(0, &label.replace('&', "&&"), 0xE713);
                    e.sub = sub;
                    out.push(e);
                }
            }
        }
    }
    normalize(out)
}

/// Contributions are capabilities selected by the provider, never reconstructed from config.
/// An explicit order can omit an action (hide it) or nest it in a group. Missing context uses the defaults.
pub(crate) fn arrange(context: &str, items: Vec<Contribution>) -> Vec<Entry> {
    let configured = match load() {
        Ok(p) => p.for_context(context),
        Err(e) => {
            // Bad config must not break the normal menu. The original file is left untouched.
            static REPORTED: std::sync::atomic::AtomicBool =
                std::sync::atomic::AtomicBool::new(false);
            if !REPORTED.swap(true, Ordering::Relaxed) {
                rexplorer_core::crash::log(&format!("context-menu.ini ignored: {e}"));
            }
            None
        }
    };
    match configured {
        None => {
            // Compact default: utilities form one submenu while common file operations retain their order.
            let mut out = Vec::new();
            let mut sub = Vec::new();
            let mut at = None;
            for (id, e) in items {
                if TOOLS.contains(&id) {
                    at.get_or_insert(out.len());
                    sub.push(e);
                } else {
                    out.push(e);
                }
            }
            if !sub.is_empty() {
                let mut e = Entry::new(0, rexplorer_core::i18n::tr("menu.list.tools"), 0xE713);
                e.sub = sub;
                out.insert(at.unwrap_or(0), e);
            }
            normalize(out)
        }
        Some(nodes) => {
            let mut available = items.into_iter().filter(|(id, _)| *id != "-").collect();
            materialize(nodes, &mut available)
        }
    }
}

/// Match the semantic location and concrete selected rows, rather than trusting the current active index.
/// No shell attributes or file reads here; a menu message loop may reload, switch, or sort a tab.
#[derive(PartialEq, Eq)]
pub(crate) enum RowIdentity {
    Shell(Vec<u8>),
    Search(Vec<u8>, Vec<u8>),
    Archive(rexplorer_core::archive::Entry),
    Sftp(String, bool, bool, u64, Option<u32>),
}

#[derive(PartialEq, Eq)]
enum PlaceIdentity {
    Shell(u64, Vec<u8>),
    Search(u64, Vec<u8>),
    Archive(String),
    Sftp(String),
}

fn place(src: &Source) -> Option<PlaceIdentity> {
    Some(match src {
        Source::Shell(l) => PlaceIdentity::Shell(l.id, source::pidl_bytes(&l.folder.pidl).into()),
        Source::Search(s) => {
            PlaceIdentity::Search(s.generation, source::pidl_bytes(&s.root).into())
        }
        Source::Archive(a) => PlaceIdentity::Archive(a.listing.editing_name()),
        Source::Sftp(v) => PlaceIdentity::Sftp(v.url()),
        _ => return None,
    })
}

pub(crate) fn row(src: &Source, i: usize) -> Option<RowIdentity> {
    Some(match src {
        Source::Shell(l) => RowIdentity::Shell(source::pidl_bytes(&l.items.get(i)?.pidl).into()),
        Source::Search(s) => {
            let r = s.rows.get(i)?;
            RowIdentity::Search(
                source::pidl_bytes(&r.folder_pidl).into(),
                source::pidl_bytes(&r.item.pidl).into(),
            )
        }
        Source::Archive(a) => RowIdentity::Archive(a.rows.get(i)?.clone()),
        Source::Sftp(v) => {
            let e = v.rows.get(i)?;
            RowIdentity::Sftp(e.name.clone(), e.dir, e.link, e.size, e.mtime)
        }
        _ => return None,
    })
}

pub(crate) struct TabIdentity {
    id: Arc<AtomicU64>,
    generation: u64,
    place: PlaceIdentity,
}

impl TabIdentity {
    pub(crate) fn capture(t: &crate::nav::Tab) -> Option<Self> {
        if t.loading.is_some() {
            return None;
        }
        Some(Self {
            id: t.latest.clone(),
            generation: t.latest.load(Ordering::Relaxed),
            place: place(t.source.as_ref()?)?,
        })
    }

    pub(crate) fn matches(&self, t: &crate::nav::Tab) -> bool {
        t.loading.is_none()
            && Arc::ptr_eq(&self.id, &t.latest)
            && self.generation == t.latest.load(Ordering::Relaxed)
            && t.source.as_ref().and_then(place).as_ref() == Some(&self.place)
    }
}

pub(crate) struct Snapshot {
    list: HWND,
    tab: TabIdentity,
    /// Whether the menu was for a selected item; a background pick never reads accidental selection.
    on_item: bool,
    rows: Vec<(usize, RowIdentity)>,
    focused: isize,
    other: Option<TabIdentity>,
    clipboard: u32,
}

impl Snapshot {
    pub(crate) unsafe fn capture(app: *mut App, on_item: bool) -> Option<Self> {
        let list = (*app).list;
        let sel = if on_item {
            crate::list::selected_indices(list)
        } else {
            Vec::new()
        };
        if on_item && sel.is_empty() {
            return None;
        }
        let focused = SendMessageW(
            list,
            LVM_GETNEXTITEM,
            Some(WPARAM(usize::MAX)),
            Some(LPARAM(LVNI_FOCUSED as isize)),
        )
        .0;
        let t = crate::nav::cur(app);
        let tab = TabIdentity::capture(t)?;
        let src = t.source.as_ref()?;
        let rows = sel.into_iter().map(|i| Some((i, row(src, i)?))).collect::<Option<Vec<_>>>()?;
        let other = crate::dual::other_tab(app).and_then(|i| {
            // Explicit field borrow: `(*app).tabs.get(i)` would be an implicit autoref through the
            // raw pointer, which dangerous_implicit_autorefs (deny) rejects.
            let tabs = &(*app).tabs;
            tabs.get(i).and_then(TabIdentity::capture)
        });
        Some(Self {
            list,
            tab,
            on_item,
            rows,
            focused,
            other,
            clipboard: clipboard_sequence(),
        })
    }

    pub(crate) fn indices(&self) -> Vec<usize> {
        self.rows.iter().map(|(i, _)| *i).collect()
    }
    pub(crate) fn one(&self) -> Option<usize> {
        match &self.rows[..] {
            [(i, _)] => Some(*i),
            _ => None,
        }
    }
    pub(crate) fn focused_selected(&self) -> bool {
        self.rows.iter().any(|(i, _)| *i as isize == self.focused)
    }

    pub(crate) unsafe fn current(&self, app: *mut App) -> bool {
        // Explicit field borrows, as in `capture`: no implicit autoref through the raw pointer, and
        // each borrow ends before the next call that could pump messages.
        let active_ok = {
            let tabs = &(*app).tabs;
            tabs.get((*app).active).is_some_and(|tab| self.tab.matches(tab))
        };
        if self.list != (*app).list || !active_ok {
            return false;
        }
        if let Some(other) = &self.other
            && !crate::dual::other_tab(app)
                .and_then(|i| {
                    let tabs = &(*app).tabs;
                    tabs.get(i)
                })
                .is_some_and(|t| other.matches(t))
        {
            return false;
        }
        if self.on_item {
            let sel = crate::list::selected_indices(self.list);
            if sel != self.indices() {
                return false;
            }
            let focus = SendMessageW(
                self.list,
                LVM_GETNEXTITEM,
                Some(WPARAM(usize::MAX)),
                Some(LPARAM(LVNI_FOCUSED as isize)),
            )
            .0;
            if focus != self.focused {
                return false;
            }
            let Some(src) = crate::nav::source(app) else {
                return false;
            };
            if !self.rows.iter().all(|(i, old)| row(src, *i).as_ref() == Some(old)) {
                return false;
            }
        }
        true
    }

    pub(crate) fn has_other(&self) -> bool {
        self.other.is_some()
    }

    pub(crate) unsafe fn clipboard_current(&self) -> bool {
        self.clipboard == clipboard_sequence()
    }
}

/// The clipboard's change counter: equal values mean the clipboard has not been replaced since.
/// Paste picks compare it against the value taken when their transfer was planned.
pub(crate) fn clipboard_sequence() -> u32 {
    unsafe { GetClipboardSequenceNumber() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn configuration_never_creates_unoffered_action() {
        let p = preset::Preset::parse(
            "[context.file.single]\norder=-,cmd.delete,-,grp.tools,-\n[group.tools]\nlabel=Tools\nitems=cmd.copy,cmd.copy_sha256",
        ).unwrap();
        let mut available = [("cmd.copy", Entry::new(43, "Copy", 0))].into_iter().collect();
        let entries = materialize(
            p.for_context("context.file.single").unwrap(),
            &mut available,
        );
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].sub.len(), 1);
        assert_eq!(entries[0].sub[0].id, 43);
        assert!(available.is_empty());
    }

    #[test]
    fn an_empty_group_disappears_and_separators_collapse() {
        let p = preset::Preset::parse(
            "[context.sftp]\norder=-,grp.tools,-,cmd.copy,-,-\n[group.tools]\nlabel=Tools\nitems=cmd.copy_sha256",
        ).unwrap();
        let mut available = [("cmd.copy", Entry::new(43, "Copy", 0))].into_iter().collect();
        let entries = materialize(p.for_context("context.sftp").unwrap(), &mut available);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].id, 43);
    }
}

//! Settings projection of the validated semantic menu preset. No command IDs,
//! execution paths, or provider capabilities come from the editor.
use std::ffi::c_void;
use std::sync::Once;

use rexplorer_core::i18n::tr;
use rexplorer_core::settings::Theme;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::*;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    EnableWindow,
    GetFocus,
    IsWindowEnabled,
    SetFocus,
};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{HSTRING, w};

use super::preset::{CONTEXTS, Node, Preset};
use super::{MAX_CONFIG_BYTES, read_file};
use crate::theme;

const STYLE: WINDOW_STYLE =
    WINDOW_STYLE(WS_POPUP.0 | WS_CAPTION.0 | WS_SYSMENU.0 | WS_THICKFRAME.0);
const PREFERRED: (i32, i32) = (690, 540);
const MINIMUM: (i32, i32) = (560, 440);

const CONTEXT_LABELS: &[&str] = &[
    "dlg.menu.context_file_single",
    "dlg.menu.context_file_multi",
    "dlg.menu.context_folder_single",
    "dlg.menu.context_folder_multi",
    "dlg.menu.context_folder_background",
    "dlg.menu.context_search",
    "dlg.menu.context_search_background",
    "dlg.menu.context_home",
    "dlg.menu.context_home_background",
    "dlg.menu.context_sidebar",
    "dlg.menu.context_archive",
    "dlg.menu.context_sftp",
    "dlg.menu.context_sftp_background",
];

fn action_label(id: &str) -> &'static str {
    let key = match id {
        "cmd.enter" => "tb.action_open",
        "cmd.open_tab" => "side.open_tab",
        "cmd.new_window" => "side.open_window",
        "cmd.open_location" => "menu.list.open_location",
        "cmd.copy" => "tb.copy",
        "cmd.cut" => "tb.cut",
        "cmd.paste" => "menu.list.paste",
        "cmd.paste_shortcut" => "menu.list.paste_shortcut",
        "cmd.rename" => "tb.rename",
        "cmd.delete" => "tb.delete",
        "cmd.rename_several" => "menu.list.rename_several",
        "cmd.copy_path" => "menu.list.copy_path",
        "cmd.copy_sha256" => "menu.list.copy_sha256",
        "cmd.tags" => "menu.list.tags",
        "cmd.remove_tags" => "menu.list.remove_tags",
        "cmd.properties" => "menu.more.properties",
        "cmd.pin" => "menu.more.pin_home",
        "cmd.unpin" => "menu.list.unpin_home",
        "cmd.run_as_admin" => "menu.list.run_as_admin",
        "cmd.restore_all" => "menu.more.restore_all",
        "cmd.new_folder" => "menu.new.folder",
        "cmd.refresh" => "menu.list.refresh",
        "cmd.terminal" => "tb.terminal",
        "cmd.copy_address" => "menu.crumb.copy",
        "cmd.copy_to_other" => "menu.more.copy_to_other",
        "cmd.move_to_other" => "menu.more.move_to_other",
        "cmd.windows_menu" => "menu.list.windows_menu",
        "cmd.folder_options" => "menu.more.folder_options",
        "cmd.home_recent" => "menu.list.show_recent",
        "cmd.home_frequent" => "menu.list.show_frequent",
        "cmd.home_cloud" => "menu.list.show_cloud",
        "cmd.side_remove" => "side.remove_frequent",
        "cmd.remove_bookmark" => "side.remove_bookmark",
        "cmd.extract_all" => "menu.source.extract_all_to",
        "cmd.extract_here" => "menu.source.extract_here",
        "dynamic.view" => "menu.list.view",
        "dynamic.sort" => "menu.list.sort_by",
        _ => return "",
    };
    tr(key)
}

/// Possibilities, not permissions: the provider filters the actual capabilities
/// every time a menu opens. The default preview contains conditional actions.
fn possible(context: &str) -> &'static [&'static str] {
    match context {
        "context.file.single" => &[
            "cmd.enter",
            "-",
            "cmd.copy",
            "cmd.cut",
            "cmd.rename",
            "cmd.delete",
            "cmd.copy_path",
            "cmd.copy_sha256",
            "cmd.tags",
            "cmd.remove_tags",
            "cmd.copy_to_other",
            "cmd.move_to_other",
            "cmd.run_as_admin",
            "-",
            "cmd.properties",
            "-",
            "cmd.windows_menu",
        ],
        "context.file.multi" => &[
            "cmd.copy",
            "cmd.cut",
            "cmd.rename_several",
            "cmd.delete",
            "cmd.copy_path",
            "cmd.copy_sha256",
            "cmd.tags",
            "cmd.remove_tags",
            "cmd.copy_to_other",
            "cmd.move_to_other",
            "-",
            "cmd.properties",
            "-",
            "cmd.windows_menu",
        ],
        "context.folder.single" => &[
            "cmd.enter",
            "cmd.open_tab",
            "cmd.new_window",
            "-",
            "cmd.copy",
            "cmd.cut",
            "cmd.rename",
            "cmd.delete",
            "cmd.copy_path",
            "cmd.tags",
            "cmd.remove_tags",
            "cmd.copy_to_other",
            "cmd.move_to_other",
            "cmd.pin",
            "cmd.run_as_admin",
            "-",
            "cmd.properties",
            "-",
            "cmd.windows_menu",
        ],
        "context.folder.multi" => &[
            "cmd.open_tab",
            "-",
            "cmd.copy",
            "cmd.cut",
            "cmd.rename_several",
            "cmd.delete",
            "cmd.copy_path",
            "cmd.tags",
            "cmd.remove_tags",
            "cmd.copy_to_other",
            "cmd.move_to_other",
            "cmd.pin",
            "-",
            "cmd.properties",
            "-",
            "cmd.windows_menu",
        ],
        "context.folder.background" => &[
            "dynamic.view",
            "dynamic.sort",
            "-",
            "cmd.new_folder",
            "cmd.paste",
            "cmd.paste_shortcut",
            "cmd.pin",
            "cmd.terminal",
            "cmd.restore_all",
            "cmd.refresh",
            "-",
            "cmd.windows_menu",
        ],
        "context.search" => &[
            "cmd.enter",
            "cmd.open_tab",
            "cmd.new_window",
            "cmd.open_location",
            "-",
            "cmd.copy",
            "cmd.rename",
            "cmd.rename_several",
            "cmd.delete",
            "cmd.copy_path",
            "cmd.tags",
            "cmd.remove_tags",
            "cmd.copy_to_other",
            "cmd.move_to_other",
            "-",
            "cmd.properties",
            "-",
            "cmd.windows_menu",
        ],
        "context.search.background" => {
            &["dynamic.view", "dynamic.sort", "-", "cmd.refresh", "-", "cmd.windows_menu"]
        }
        "context.home" => &[
            "cmd.enter",
            "cmd.open_tab",
            "cmd.new_window",
            "cmd.open_location",
            "-",
            "cmd.copy",
            "cmd.pin",
            "cmd.unpin",
            "-",
            "cmd.properties",
            "-",
            "cmd.windows_menu",
        ],
        "context.home.background" => &[
            "cmd.refresh",
            "-",
            "cmd.home_recent",
            "cmd.home_frequent",
            "cmd.home_cloud",
            "-",
            "cmd.folder_options",
        ],
        "context.sidebar" => &[
            "cmd.enter",
            "cmd.open_tab",
            "cmd.new_window",
            "cmd.pin",
            "cmd.unpin",
            "cmd.side_remove",
            "cmd.remove_bookmark",
            "-",
            "cmd.windows_menu",
        ],
        "context.archive" => &["cmd.extract_all", "cmd.extract_here"],
        "context.sftp" => {
            &["cmd.enter", "cmd.copy", "cmd.delete", "-", "cmd.copy_address", "cmd.refresh"]
        }
        "context.sftp.background" => {
            &["cmd.paste", "cmd.new_folder", "-", "cmd.copy_address", "cmd.refresh"]
        }
        _ => &[],
    }
}

fn default_nodes(context: &str, tools_label: &str) -> Vec<Node> {
    let mut out = Vec::new();
    let mut tools = Vec::new();
    let mut at = None;
    for id in possible(context) {
        let n = if *id == "-" {
            Node::Separator
        } else {
            Node::Action((*id).into())
        };
        if super::TOOLS.contains(id) {
            at.get_or_insert(out.len());
            tools.push(n);
        } else {
            out.push(n);
        }
    }
    if let Some(at) = at {
        out.insert(
            at,
            Node::Group {
                label: tools_label.into(),
                items: tools,
            },
        );
    }
    out
}

fn contains(nodes: &[Node], id: &str) -> bool {
    nodes.iter().any(|n| match n {
        Node::Action(a) => a == id,
        Node::Group { items, .. } => contains(items, id),
        Node::Separator => false,
    })
}

fn parents_mut<'a>(nodes: &'a mut Vec<Node>, path: &[usize]) -> Option<&'a mut Vec<Node>> {
    let Some((&i, rest)) = path.split_first() else {
        return Some(nodes);
    };
    match nodes.get_mut(i)? {
        Node::Group { items, .. } => parents_mut(items, rest),
        _ => None,
    }
}

fn flatten(nodes: &[Node], path: &mut Vec<usize>, out: &mut Vec<(Vec<usize>, String)>) {
    for (i, node) in nodes.iter().enumerate() {
        path.push(i);
        let indent = "    ".repeat(path.len().saturating_sub(1));
        let text = match node {
            Node::Action(id) => format!("{indent}{}", action_label(id).replace('&', "")),
            Node::Separator => format!("{indent}────────"),
            Node::Group { label, .. } => format!("{indent}▸ {label}"),
        };
        out.push((path.clone(), text));
        if let Node::Group { items, .. } = node {
            flatten(items, path, out);
        }
        path.pop();
    }
}

fn draft_text(
    base: &Preset,
    drafts: &[Option<Vec<Node>>],
    original: Option<&[u8]>,
) -> Result<String, &'static str> {
    let mut edited = base.clone();
    let mut changed = Vec::new();
    for (context, nodes) in CONTEXTS.iter().zip(drafts) {
        if &edited.for_context(context) != nodes {
            edited.replace_context(context, nodes.as_deref());
            changed.push(*context);
        }
    }
    // A valid existing file is edited in place (comments and order kept).
    // Anything else -- no file, non-UTF-8 bytes, or a preset that no longer
    // parses (the Reset-invalid path, where base/drafts are the defaults) --
    // gets the canonical whole-file form, so Apply can always recover a
    // valid file instead of re-saving (or failing on) the invalid text.
    let text = match original.and_then(|b| std::str::from_utf8(b).ok()) {
        Some(text) if !text.trim().is_empty() && Preset::parse(text).is_ok() => {
            edited.to_ini_preserving(base, &changed, text)
        }
        _ => edited.to_ini(),
    };
    if text.len() as u64 > MAX_CONFIG_BYTES {
        return Err("file too large");
    }
    Preset::parse(&text)?;
    Ok(text)
}

#[derive(Clone, Copy)]
#[repr(usize)]
enum C {
    ContextLabel,
    Context,
    Mode,
    ActionsLabel,
    List,
    AvailableLabel,
    Available,
    Add,
    Sep,
    GroupLabel,
    GroupName,
    Group,
    Ungroup,
    Up,
    Down,
    Remove,
    Defaults,
    Hint,
    Status,
    Apply,
    Cancel,
}
const N: usize = C::Cancel as usize + 1;
fn id(c: C) -> i32 {
    400 + c as i32
}
struct State {
    theme: Theme,
    font: HFONT,
    own_font: bool,
    bg: HBRUSH,
    field: HBRUSH,
    hs: [HWND; N],
    ready: bool,
    laying_out: bool,
    scroll: crate::fit::Scroll,
    original: Option<Vec<u8>>,
    base: Preset,
    drafts: Vec<Option<Vec<Node>>>,
    invalid: Option<&'static str>,
    context: usize,
    rows: Vec<Vec<usize>>,
    available: Vec<&'static str>,
    done: bool,
}
impl State {
    fn h(&self, c: C) -> HWND {
        self.hs[c as usize]
    }
    fn nodes(&self) -> Vec<Node> {
        self.drafts[self.context]
            .clone()
            .unwrap_or_else(|| default_nodes(CONTEXTS[self.context], tr("menu.list.tools")))
    }
}

unsafe fn set_text(h: HWND, text: &str) {
    let _ = SetWindowTextW(h, &HSTRING::from(text));
}
unsafe fn combo_add(h: HWND, text: &str) {
    SendMessageW(
        h,
        CB_ADDSTRING,
        None,
        Some(LPARAM(HSTRING::from(text).as_ptr() as isize)),
    );
}
unsafe fn selected(h: HWND, msg: u32) -> Option<usize> {
    usize::try_from(SendMessageW(h, msg, None, None).0).ok()
}
unsafe fn label_input(h: HWND) -> String {
    let mut buf = [0u16; 161];
    let n = GetWindowTextW(h, &mut buf).max(0) as usize;
    String::from_utf16_lossy(&buf[..n.min(buf.len())]).trim().into()
}

unsafe fn refresh(st: &mut State, select: Option<&[usize]>) {
    let nodes = st.nodes();
    let mut rows = Vec::new();
    flatten(&nodes, &mut Vec::new(), &mut rows);
    let list = st.h(C::List);
    SendMessageW(list, LB_RESETCONTENT, None, None);
    for (_, text) in &rows {
        SendMessageW(
            list,
            LB_ADDSTRING,
            None,
            Some(LPARAM(HSTRING::from(text).as_ptr() as isize)),
        );
    }
    st.rows = rows.into_iter().map(|(p, _)| p).collect();
    if let Some(index) = select.and_then(|s| st.rows.iter().position(|p| p == s)) {
        SendMessageW(list, LB_SETCURSEL, Some(WPARAM(index)), None);
    }
    let av = st.h(C::Available);
    SendMessageW(av, CB_RESETCONTENT, None, None);
    st.available = possible(CONTEXTS[st.context])
        .iter()
        .copied()
        .filter(|id| *id != "-" && !contains(&nodes, id))
        .collect();
    for a in &st.available {
        combo_add(av, action_label(a));
    }
    if !st.available.is_empty() {
        SendMessageW(av, CB_SETCURSEL, Some(WPARAM(0)), None);
    }
    set_text(
        st.h(C::Mode),
        tr(if st.drafts[st.context].is_some() {
            "dlg.menu.custom"
        } else {
            "dlg.menu.default"
        }),
    );
    let invalid = st.invalid.is_some();
    set_text(
        st.h(C::Defaults),
        tr(if invalid {
            "dlg.menu.reset_invalid"
        } else {
            "dlg.menu.defaults"
        }),
    );
    set_text(
        st.h(C::Status),
        &st.invalid
            .map(|e| format!("{} ({e})", tr("dlg.menu.invalid")))
            .unwrap_or_default(),
    );
    for c in [
        C::Context,
        C::List,
        C::Available,
        C::Add,
        C::Sep,
        C::GroupName,
        C::Group,
        C::Ungroup,
        C::Up,
        C::Down,
        C::Remove,
        C::Apply,
    ] {
        let _ = EnableWindow(st.h(c), !invalid);
    }
    if !invalid {
        selection_controls(st);
    }
}

unsafe fn selection_controls(st: &State) {
    let mut nodes = st.nodes();
    let path = selected(st.h(C::List), LB_GETCURSEL).and_then(|i| st.rows.get(i));
    let info = path.and_then(|p| {
        let (&i, parents) = p.split_last()?;
        let siblings = parents_mut(&mut nodes, parents)?;
        let node = siblings.get(i)?;
        Some((i, siblings.len(), node.clone(), p.len()))
    });
    let group = info.as_ref().and_then(|(_, _, node, _)| match node {
        Node::Group { label, .. } => Some(label.as_str()),
        _ => None,
    });
    if let Some(label) = group {
        set_text(st.h(C::GroupName), label);
    }
    let allow_add = info.as_ref().is_none_or(|(_, _, _, depth)| *depth < 4 || group.is_none());
    let allow_group = info.as_ref().is_none_or(|(_, _, _, depth)| *depth < 4 || group.is_some());
    for (c, enable) in [
        (C::Add, allow_add && !st.available.is_empty()),
        (C::Available, allow_add && !st.available.is_empty()),
        (C::Sep, allow_add),
        (C::Group, allow_group),
        (C::Up, info.as_ref().is_some_and(|(i, _, _, _)| *i > 0)),
        (
            C::Down,
            info.as_ref().is_some_and(|(i, n, _, _)| i + 1 < *n),
        ),
        (C::Remove, info.is_some()),
        (C::Ungroup, group.is_some()),
    ] {
        let _ = EnableWindow(st.h(c), enable);
    }
}

/// Selecting a group inserts into that group; selecting a leaf inserts after it.
fn insert(nodes: &mut Vec<Node>, path: Option<&[usize]>, node: Node) -> Option<Vec<usize>> {
    if let Some(path) = path {
        let (&i, ancestors) = path.split_last()?;
        let siblings = parents_mut(nodes, ancestors)?;
        let mut out = ancestors.to_vec();
        if let Some(Node::Group { items, .. }) = siblings.get_mut(i) {
            if path.len() >= 4 {
                return None;
            }
            out.push(i);
            out.push(items.len());
            items.push(node);
        } else {
            let pos = (i + 1).min(siblings.len());
            siblings.insert(pos, node);
            out.push(pos);
        }
        return Some(out);
    }
    let index = nodes.len();
    nodes.push(node);
    Some(vec![index])
}

unsafe fn mutate(st: &mut State, cmd: i32) {
    if st.invalid.is_some() {
        return;
    }
    let path = selected(st.h(C::List), LB_GETCURSEL).and_then(|i| st.rows.get(i)).cloned();
    let mut nodes = st.nodes();
    let selected_path = if cmd == id(C::Add) {
        let Some(action) =
            selected(st.h(C::Available), CB_GETCURSEL).and_then(|i| st.available.get(i))
        else {
            return;
        };
        if contains(&nodes, action) {
            return;
        }
        insert(&mut nodes, path.as_deref(), Node::Action((*action).into()))
    } else if cmd == id(C::Sep) {
        insert(&mut nodes, path.as_deref(), Node::Separator)
    } else if cmd == id(C::Group) {
        let label = label_input(st.h(C::GroupName));
        if label.is_empty() || label.chars().count() > 80 || label.chars().any(char::is_control) {
            set_text(st.h(C::Status), tr("dlg.menu.invalid"));
            return;
        }
        if let Some(path) = path.as_ref() {
            let Some((&i, ancestors)) = path.split_last() else {
                return;
            };
            let Some(siblings) = parents_mut(&mut nodes, ancestors) else {
                return;
            };
            if let Some(Node::Group { label: l, .. }) = siblings.get_mut(i) {
                *l = label;
            } else {
                if path.len() >= 4 || i >= siblings.len() {
                    return;
                }
                let old = siblings.remove(i);
                siblings.insert(
                    i,
                    Node::Group {
                        label,
                        items: vec![old],
                    },
                );
            }
            Some(path.clone())
        } else {
            insert(
                &mut nodes,
                None,
                Node::Group {
                    label,
                    items: vec![],
                },
            )
        }
    } else {
        let Some(path) = path.as_ref() else { return };
        let Some((&i, ancestors)) = path.split_last() else {
            return;
        };
        let Some(siblings) = parents_mut(&mut nodes, ancestors) else {
            return;
        };
        if i >= siblings.len() {
            return;
        }
        let mut out = ancestors.to_vec();
        if cmd == id(C::Up) && i > 0 {
            siblings.swap(i, i - 1);
            out.push(i - 1);
        } else if cmd == id(C::Down) && i + 1 < siblings.len() {
            siblings.swap(i, i + 1);
            out.push(i + 1);
        } else if cmd == id(C::Remove) {
            siblings.remove(i);
            out.push(i.min(siblings.len().saturating_sub(1)));
        } else if cmd == id(C::Ungroup) {
            if !matches!(siblings.get(i), Some(Node::Group { .. })) {
                return;
            }
            if let Node::Group { items, .. } = siblings.remove(i) {
                siblings.splice(i..i, items);
                out.push(i);
            }
        } else {
            return;
        }
        Some(out)
    };
    let Some(selected_path) = selected_path else {
        return;
    };
    st.drafts[st.context] = Some(nodes);
    refresh(st, Some(&selected_path));
}

unsafe fn save(st: &mut State) -> bool {
    if st.invalid.is_some() {
        return false;
    }
    // Cancel and unchanged Apply never rewrite an existing file or strip comments.
    let unchanged = st.drafts.iter().zip(CONTEXTS).all(|(a, c)| a == &st.base.for_context(c))
        && st.original.as_ref().is_none_or(|b| {
            std::str::from_utf8(b).ok().and_then(|s| Preset::parse(s).ok()).is_some()
        });
    let text = match draft_text(&st.base, &st.drafts, st.original.as_deref()) {
        Ok(t) => t,
        Err(e) => {
            set_text(
                st.h(C::Status),
                &format!("{} ({e})", tr("dlg.menu.invalid")),
            );
            return false;
        }
    };
    let saved = (|| {
        let dir = rexplorer_core::settings::dir();
        let _transaction =
            rexplorer_core::settings::transaction(&dir).map_err(|_| "dlg.menu.save_failed")?;
        if !read_file().is_ok_and(|b| b == st.original) {
            return Err("dlg.menu.changed");
        }
        if !unchanged {
            let path = dir.join("context-menu.ini");
            std::fs::create_dir_all(&dir).map_err(|_| "dlg.menu.save_failed")?;
            rexplorer_core::settings::write_atomic(&path, text)
                .map_err(|_| "dlg.menu.save_failed")?;
        }
        Ok(())
    })();
    if let Err(key) = saved {
        set_text(st.h(C::Status), tr(key));
        return false;
    }
    true
}

unsafe fn create(hwnd: HWND, st: &mut State) -> bool {
    let hinst = GetModuleHandleW(None).map(Into::into).unwrap_or_default();
    let defs = [
        (C::ContextLabel, w!("STATIC"), "dlg.menu.context", 0, 0),
        (
            C::Context,
            w!("COMBOBOX"),
            "",
            WS_TABSTOP.0 | WS_VSCROLL.0 | CBS_DROPDOWNLIST as u32,
            0,
        ),
        (C::Mode, w!("STATIC"), "", 0, 0),
        (C::ActionsLabel, w!("STATIC"), "dlg.menu.actions", 0, 0),
        (
            C::List,
            w!("LISTBOX"),
            "",
            WS_TABSTOP.0 | WS_VSCROLL.0 | LBS_NOTIFY as u32 | LBS_NOINTEGRALHEIGHT as u32,
            WS_EX_CLIENTEDGE.0,
        ),
        (C::AvailableLabel, w!("STATIC"), "dlg.menu.available", 0, 0),
        (
            C::Available,
            w!("COMBOBOX"),
            "",
            WS_TABSTOP.0 | WS_VSCROLL.0 | CBS_DROPDOWNLIST as u32,
            0,
        ),
        (C::Add, w!("BUTTON"), "dlg.menu.add", WS_TABSTOP.0, 0),
        (C::Sep, w!("BUTTON"), "dlg.menu.separator", WS_TABSTOP.0, 0),
        (C::GroupLabel, w!("STATIC"), "dlg.menu.group_name", 0, 0),
        (
            C::GroupName,
            w!("EDIT"),
            "",
            WS_TABSTOP.0 | ES_AUTOHSCROLL as u32,
            WS_EX_CLIENTEDGE.0,
        ),
        (C::Group, w!("BUTTON"), "dlg.menu.group", WS_TABSTOP.0, 0),
        (
            C::Ungroup,
            w!("BUTTON"),
            "dlg.menu.ungroup",
            WS_TABSTOP.0,
            0,
        ),
        (C::Up, w!("BUTTON"), "dlg.menu.up", WS_TABSTOP.0, 0),
        (C::Down, w!("BUTTON"), "dlg.menu.down", WS_TABSTOP.0, 0),
        (C::Remove, w!("BUTTON"), "dlg.menu.remove", WS_TABSTOP.0, 0),
        (
            C::Defaults,
            w!("BUTTON"),
            "dlg.menu.defaults",
            WS_TABSTOP.0,
            0,
        ),
        (C::Hint, w!("STATIC"), "dlg.menu.hint", 0, 0),
        (C::Status, w!("STATIC"), "", 0, 0),
        (
            C::Apply,
            w!("BUTTON"),
            "dlg.menu.apply",
            WS_TABSTOP.0 | BS_DEFPUSHBUTTON as u32,
            0,
        ),
        (C::Cancel, w!("BUTTON"), "conn.cancel", WS_TABSTOP.0, 0),
    ];
    for (c, class, key, style, ex) in defs {
        let caption = if key.is_empty() { "" } else { tr(key) };
        let h = CreateWindowExW(
            WINDOW_EX_STYLE(ex),
            class,
            &HSTRING::from(caption),
            WS_CHILD | WS_VISIBLE | WINDOW_STYLE(style),
            0,
            0,
            0,
            0,
            Some(hwnd),
            Some(HMENU(id(c) as usize as *mut c_void)),
            Some(hinst),
            None,
        )
        .unwrap_or_default();
        if h.is_invalid() {
            return false;
        }
        st.hs[c as usize] = h;
        SendMessageW(
            h,
            WM_SETFONT,
            Some(WPARAM(st.font.0 as usize)),
            Some(LPARAM(1)),
        );
        theme::apply_control(h, &st.theme);
    }
    for (c, label) in [
        (C::List, "dlg.menu.actions"),
        (C::Context, "dlg.menu.context"),
        (C::Available, "dlg.menu.available"),
        (C::GroupName, "dlg.menu.group_name"),
    ] {
        let _ = rexplorer_core::access::set_name(st.h(c), tr(label));
    }
    SendMessageW(st.h(C::GroupName), EM_LIMITTEXT, Some(WPARAM(160)), None);
    for key in CONTEXT_LABELS {
        combo_add(st.h(C::Context), tr(key));
    }
    SendMessageW(st.h(C::Context), CB_SETCURSEL, Some(WPARAM(0)), None);
    st.ready = true;
    refresh(st, None);
    true
}

fn dpi(hwnd: HWND) -> i32 {
    theme::text_dpi(unsafe { GetDpiForWindow(hwnd) }).max(96) as i32
}
fn minimum(hwnd: HWND) -> (i32, i32) {
    let d = dpi(hwnd);
    (MINIMUM.0 * d / 96, MINIMUM.1 * d / 96)
}
unsafe fn place(hwnd: HWND, st: &State) {
    let mut rc = RECT::default();
    let _ = GetClientRect(hwnd, &mut rc);
    let (mw, mh) = minimum(hwnd);
    let cw = rc.right.max(mw);
    let ch = rc.bottom.max(mh);
    let d = dpi(hwnd);
    let s = |x: i32| x * d / 96;
    let (pad, gap, row, labelw) = (s(12), s(8), s(30), s(125));
    let x = pad + labelw + gap;
    let w = (cw - x - pad).max(1);
    let mv = |c: C, x: i32, y: i32, w: i32, h: i32| {
        let _ = MoveWindow(
            st.h(c),
            x - st.scroll.x,
            y - st.scroll.y,
            w.max(1),
            h.max(1),
            true,
        );
    };
    mv(C::ContextLabel, pad, pad, labelw, row);
    mv(C::Context, x, pad, w, s(230));
    mv(C::Mode, x, pad + row + gap, w, row);
    let list_y = pad + 2 * (row + gap);
    let bottom = ch - pad;
    let button_y = bottom - row;
    let status_y = button_y - 2 * row;
    let hint_y = status_y - row;
    let group_y = hint_y - row - gap;
    let add_y = group_y - row - gap;
    let move_y = add_y - row - gap;
    mv(C::ActionsLabel, pad, list_y, labelw, row);
    mv(C::List, x, list_y, w, (move_y - list_y - gap).max(row));
    let bw = (w - 2 * gap) / 3;
    for (c, i) in [(C::Up, 0), (C::Down, 1), (C::Remove, 2)] {
        mv(c, x + i * (bw + gap), move_y, bw, row);
    }
    mv(C::AvailableLabel, pad, add_y, labelw, row);
    mv(C::Available, x, add_y, bw, s(230));
    mv(C::Add, x + bw + gap, add_y, bw, row);
    mv(C::Sep, x + 2 * (bw + gap), add_y, bw, row);
    mv(C::GroupLabel, pad, group_y, labelw, row);
    mv(C::GroupName, x, group_y, bw, row);
    mv(C::Group, x + bw + gap, group_y, bw, row);
    mv(C::Ungroup, x + 2 * (bw + gap), group_y, bw, row);
    mv(C::Hint, pad, hint_y, cw - 2 * pad, row);
    mv(C::Status, pad, status_y, cw - 2 * pad, 2 * row);
    mv(C::Defaults, pad, button_y, (cw - 2 * pad) / 2, row);
    let btn = s(104);
    mv(C::Apply, cw - pad - 2 * btn - gap, button_y, btn, row);
    mv(C::Cancel, cw - pad - btn, button_y, btn, row);
}

/// Fit the scroll bars and place the controls. Raw pointer throughout, like
/// settings_shortcuts::fit: Scroll::fit can show or hide a bar, which sends
/// WM_SIZE synchronously; the guard makes that re-entrant pass a no-op
/// instead of a second &mut State aliasing this one. The scroll state is
/// fitted on a copy and written back for the same reason. False when the
/// controls do not exist yet (the caller falls through to DefWindowProc).
unsafe fn layout(hwnd: HWND, st: *mut State) -> bool {
    if !(*st).ready {
        return false;
    }
    if (*st).laying_out {
        return true;
    }
    (*st).laying_out = true;
    let mut scroll = (*st).scroll;
    scroll.fit(hwnd, minimum(hwnd));
    (*st).scroll = scroll;
    place(hwnd, &*st);
    (*st).laying_out = false;
    true
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if msg == WM_NCCREATE {
        let cs = &*(lparam.0 as *const CREATESTRUCTW);
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, cs.lpCreateParams as isize);
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut State;
    if ptr.is_null() {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    // Before any &mut State exists: a WM_SIZE re-entered from Scroll::fit
    // must see laying_out and stop, not alias the outer frame's state.
    if msg == WM_SIZE && layout(hwnd, ptr) {
        return LRESULT(0);
    }
    let st = &mut *ptr;
    match msg {
        WM_VSCROLL | WM_HSCROLL | WM_MOUSEWHEEL if st.ready => {
            if st.scroll.on_message(hwnd, msg, wparam, 32 * dpi(hwnd) / 96) {
                place(hwnd, st);
            }
            LRESULT(0)
        }
        WM_DPICHANGED if st.ready => {
            let frame = (wparam.0 & 0xffff) as u32;
            let font = theme::ui_font(&st.theme, frame);
            if !font.is_invalid() {
                for h in st.hs {
                    SendMessageW(
                        h,
                        WM_SETFONT,
                        Some(WPARAM(font.0 as usize)),
                        Some(LPARAM(1)),
                    );
                }
                if st.own_font {
                    let _ = DeleteObject(st.font.into());
                }
                st.font = font;
                st.own_font = true;
            }
            let r = crate::fit::window_rect(
                (
                    PREFERRED.0 * theme::text_dpi(frame) as i32 / 96,
                    PREFERRED.1 * theme::text_dpi(frame) as i32 / 96,
                ),
                STYLE,
                frame,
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
            LRESULT(0)
        }
        WM_ERASEBKGND => {
            let mut r = RECT::default();
            let _ = GetClientRect(hwnd, &mut r);
            FillRect(HDC(wparam.0 as *mut c_void), &r, st.bg);
            LRESULT(1)
        }
        WM_CTLCOLORSTATIC | WM_CTLCOLOREDIT | WM_CTLCOLORLISTBOX => {
            let dc = HDC(wparam.0 as *mut c_void);
            let h = HWND(lparam.0 as *mut c_void);
            let field = msg != WM_CTLCOLORSTATIC || h == st.h(C::GroupName);
            SetTextColor(dc, COLORREF(st.theme.text));
            SetBkColor(
                dc,
                COLORREF(if field {
                    st.theme.background
                } else {
                    st.theme.surface
                }),
            );
            LRESULT(if field { st.field.0 } else { st.bg.0 } as isize)
        }
        0x0400 => LRESULT((0x534b << 16) | id(C::Apply) as isize), // DM_GETDEFID
        WM_COMMAND if st.ready => {
            let command = (wparam.0 & 0xffff) as i32;
            let code = (wparam.0 >> 16) as u32;
            if command == id(C::Cancel) || command == IDCANCEL.0 {
                st.done = true;
            } else if command == id(C::Apply) || command == IDOK.0 {
                if IsWindowEnabled(st.h(C::Apply)).as_bool() && save(st) {
                    st.done = true;
                }
            } else if command == id(C::Context) && code == CBN_SELCHANGE {
                if let Some(i) =
                    selected(st.h(C::Context), CB_GETCURSEL).filter(|i| *i < CONTEXTS.len())
                {
                    st.context = i;
                    refresh(st, None);
                }
            } else if command == id(C::List) && code == LBN_SELCHANGE {
                selection_controls(st);
            } else if command == id(C::Defaults) {
                if st.invalid.take().is_some() {
                    st.base = Preset::default();
                    st.drafts.fill(None);
                } else {
                    st.drafts[st.context] = None;
                }
                refresh(st, None);
            } else if [C::Add, C::Sep, C::Group, C::Ungroup, C::Up, C::Down, C::Remove]
                .iter()
                .any(|c| id(*c) == command)
            {
                mutate(st, command);
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            st.done = true;
            LRESULT(0)
        }
        WM_NCDESTROY => {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            st.done = true;
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

/// Edit the global menu preset. No mutation on Cancel, parse error, or failed atomic write.
pub(crate) unsafe fn edit_settings(owner: HWND, t: &Theme) {
    let original = match read_file() {
        Ok(b) => b,
        Err(e) => {
            let _ = MessageBoxW(
                Some(owner),
                &HSTRING::from(format!("{} ({e})", tr("dlg.menu.invalid"))),
                &HSTRING::from(tr("dlg.menu.title")),
                MB_OK | MB_ICONWARNING,
            );
            return;
        }
    };
    let parsed = match &original {
        Some(bytes) => std::str::from_utf8(bytes).map_err(|_| "not UTF-8").and_then(Preset::parse),
        None => Ok(Preset::default()),
    };
    let (base, invalid) = match parsed {
        Ok(p) => (p, None),
        Err(e) => (Preset::default(), Some(e)),
    };
    let drafts = CONTEXTS.iter().map(|c| base.for_context(c)).collect();
    let frame = GetDpiForWindow(owner).max(96);
    let font = theme::ui_font(t, frame);
    let own_font = !font.is_invalid();
    let font = if own_font {
        font
    } else {
        HFONT(GetStockObject(DEFAULT_GUI_FONT).0)
    };
    let mut st = Box::new(State {
        theme: t.clone(),
        font,
        own_font,
        bg: CreateSolidBrush(COLORREF(t.surface)),
        field: CreateSolidBrush(COLORREF(t.background)),
        hs: [HWND::default(); N],
        ready: false,
        laying_out: false,
        scroll: Default::default(),
        original,
        base,
        drafts,
        invalid,
        context: 0,
        rows: vec![],
        available: vec![],
        done: false,
    });
    let hinst = GetModuleHandleW(None).map(Into::into).unwrap_or_default();
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let _ = RegisterClassW(&WNDCLASSW {
            hInstance: hinst,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpfnWndProc: Some(wndproc),
            lpszClassName: w!("FileArkMenuSettings"),
            ..Default::default()
        });
    });
    let d = theme::text_dpi(frame) as i32;
    let mut over = RECT::default();
    let _ = GetWindowRect(owner, &mut over);
    let r = crate::fit::window_rect(
        (PREFERRED.0 * d / 96, PREFERRED.1 * d / 96),
        STYLE,
        frame,
        &over,
    );
    if let Ok(hwnd) = CreateWindowExW(
        crate::rtl::layout(),
        w!("FileArkMenuSettings"),
        &HSTRING::from(tr("dlg.menu.title")),
        STYLE,
        r.left,
        r.top,
        r.right - r.left,
        r.bottom - r.top,
        Some(owner),
        None,
        Some(hinst),
        Some(&mut *st as *mut State as *const c_void),
    ) {
        if create(hwnd, &mut st) {
            theme::apply_control(hwnd, t);
            layout(hwnd, &mut *st);
            let was_enabled = IsWindowEnabled(owner).as_bool();
            if was_enabled {
                let _ = EnableWindow(owner, false);
            }
            let _ = ShowWindow(hwnd, SW_SHOW);
            let _ = SetFocus(Some(st.h(if st.invalid.is_some() {
                C::Defaults
            } else {
                C::Context
            })));
            let mut msg = MSG::default();
            #[allow(clippy::while_immutable_condition)]
            while !st.done {
                let got = GetMessageW(&mut msg, None, 0, 0).0;
                if got <= 0 {
                    if got == 0 {
                        PostQuitMessage(msg.wParam.0 as i32);
                    }
                    break;
                }
                if !IsDialogMessageW(hwnd, &msg).as_bool() {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
                if msg.message == WM_KEYDOWN && st.scroll.reveal(hwnd, GetFocus()) {
                    place(hwnd, &st);
                }
            }
            if was_enabled {
                let _ = EnableWindow(owner, true);
            }
        }
        let _ = DestroyWindow(hwnd);
    }
    if st.own_font {
        let _ = DeleteObject(st.font.into());
    }
    let _ = DeleteObject(st.bg.into());
    let _ = DeleteObject(st.field.into());
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn round_trip_preserves_other_context_and_shared_group() {
        let base=Preset::parse("[context.file.single]\norder=grp.shared\n[context.file.multi]\norder=grp.shared\n[group.shared]\nlabel=Tools\nitems=cmd.copy,cmd.delete").unwrap();
        let mut drafts: Vec<_> = CONTEXTS.iter().map(|c| base.for_context(c)).collect();
        drafts[0] = Some(vec![Node::Group {
            label: "My submenu".into(),
            items: vec![
                Node::Action("cmd.copy".into()),
                Node::Separator,
                Node::Action("cmd.copy_sha256".into()),
            ],
        }]);
        let parsed = Preset::parse(&draft_text(&base, &drafts, None).unwrap()).unwrap();
        assert_eq!(parsed.for_context(CONTEXTS[0]), drafts[0]);
        assert_eq!(
            parsed.for_context(CONTEXTS[1]),
            base.for_context(CONTEXTS[1])
        );
        drafts[0] = None;
        let parsed = Preset::parse(&draft_text(&base, &drafts, None).unwrap()).unwrap();
        assert!(parsed.for_context(CONTEXTS[0]).is_none());
    }
    #[test]
    fn every_default_context_is_a_valid_editable_preset() {
        for c in CONTEXTS {
            let nodes = default_nodes(c, "Tools");
            let mut p = Preset::default();
            p.replace_context(c, Some(&nodes));
            assert_eq!(
                Preset::parse(&p.to_ini()).unwrap().for_context(c),
                Some(nodes)
            );
        }
    }
    #[test]
    fn registered_actions_have_a_context_and_label() {
        for id in super::super::preset::ACTIONS {
            assert!(CONTEXTS.iter().any(|c| possible(c).contains(id)), "{id}");
            assert!(!action_label(id).is_empty(), "{id}");
        }
    }

    #[test]
    fn insertion_into_group_preserves_tree_and_path() {
        let mut nodes = vec![Node::Group {
            label: "T".into(),
            items: vec![],
        }];
        let path = insert(&mut nodes, Some(&[0]), Node::Action("cmd.copy".into()));
        assert_eq!(path, Some(vec![0, 0]));
        assert!(contains(&nodes, "cmd.copy"));
    }

    /// Every action a provider can contribute in each of the 13 contexts
    /// (list_provider, home/sidebar/archive/SFTP menus) must be editable
    /// here: an omission silently hides the command once that context is
    /// customized. Sets are the provider capabilities, order aside.
    #[test]
    fn possible_covers_every_provider_action_in_all_13_contexts() {
        let expected: [(&str, &[&str]); 13] = [
            (
                "context.file.single",
                &[
                    "cmd.enter",
                    "cmd.copy",
                    "cmd.cut",
                    "cmd.rename",
                    "cmd.delete",
                    "cmd.copy_path",
                    "cmd.copy_sha256",
                    "cmd.tags",
                    "cmd.remove_tags",
                    "cmd.copy_to_other",
                    "cmd.move_to_other",
                    "cmd.run_as_admin",
                    "cmd.properties",
                    "cmd.windows_menu",
                ],
            ),
            (
                "context.file.multi",
                &[
                    "cmd.copy",
                    "cmd.cut",
                    "cmd.rename_several",
                    "cmd.delete",
                    "cmd.copy_path",
                    "cmd.copy_sha256",
                    "cmd.tags",
                    "cmd.remove_tags",
                    "cmd.copy_to_other",
                    "cmd.move_to_other",
                    "cmd.properties",
                    "cmd.windows_menu",
                ],
            ),
            (
                "context.folder.single",
                &[
                    "cmd.enter",
                    "cmd.open_tab",
                    "cmd.new_window",
                    "cmd.copy",
                    "cmd.cut",
                    "cmd.rename",
                    "cmd.delete",
                    "cmd.copy_path",
                    "cmd.tags",
                    "cmd.remove_tags",
                    "cmd.copy_to_other",
                    "cmd.move_to_other",
                    "cmd.pin",
                    "cmd.run_as_admin",
                    "cmd.properties",
                    "cmd.windows_menu",
                ],
            ),
            (
                "context.folder.multi",
                &[
                    "cmd.open_tab",
                    "cmd.copy",
                    "cmd.cut",
                    "cmd.rename_several",
                    "cmd.delete",
                    "cmd.copy_path",
                    "cmd.tags",
                    "cmd.remove_tags",
                    "cmd.copy_to_other",
                    "cmd.move_to_other",
                    "cmd.pin",
                    "cmd.properties",
                    "cmd.windows_menu",
                ],
            ),
            (
                "context.folder.background",
                &[
                    "dynamic.view",
                    "dynamic.sort",
                    "cmd.new_folder",
                    "cmd.paste",
                    "cmd.paste_shortcut",
                    "cmd.pin",
                    "cmd.terminal",
                    "cmd.restore_all",
                    "cmd.refresh",
                    "cmd.windows_menu",
                ],
            ),
            (
                "context.search",
                &[
                    "cmd.enter",
                    "cmd.open_tab",
                    "cmd.new_window",
                    "cmd.open_location",
                    "cmd.copy",
                    "cmd.rename",
                    "cmd.rename_several",
                    "cmd.delete",
                    "cmd.copy_path",
                    "cmd.tags",
                    "cmd.remove_tags",
                    "cmd.copy_to_other",
                    "cmd.move_to_other",
                    "cmd.properties",
                    "cmd.windows_menu",
                ],
            ),
            (
                "context.search.background",
                &["dynamic.view", "dynamic.sort", "cmd.refresh", "cmd.windows_menu"],
            ),
            (
                "context.home",
                &[
                    "cmd.enter",
                    "cmd.open_tab",
                    "cmd.new_window",
                    "cmd.open_location",
                    "cmd.copy",
                    "cmd.pin",
                    "cmd.unpin",
                    "cmd.properties",
                    "cmd.windows_menu",
                ],
            ),
            (
                "context.home.background",
                &[
                    "cmd.refresh",
                    "cmd.home_recent",
                    "cmd.home_frequent",
                    "cmd.home_cloud",
                    "cmd.folder_options",
                ],
            ),
            (
                "context.sidebar",
                &[
                    "cmd.enter",
                    "cmd.open_tab",
                    "cmd.new_window",
                    "cmd.pin",
                    "cmd.unpin",
                    "cmd.side_remove",
                    "cmd.remove_bookmark",
                    "cmd.windows_menu",
                ],
            ),
            ("context.archive", &["cmd.extract_all", "cmd.extract_here"]),
            (
                "context.sftp",
                &["cmd.enter", "cmd.copy", "cmd.delete", "cmd.copy_address", "cmd.refresh"],
            ),
            (
                "context.sftp.background",
                &["cmd.paste", "cmd.new_folder", "cmd.copy_address", "cmd.refresh"],
            ),
        ];
        assert!(
            !possible("context.sftp").contains(&"cmd.rename"),
            "SFTP has no stable object identity"
        );
        assert_eq!(expected.len(), CONTEXTS.len());
        for (context, want) in expected {
            assert!(CONTEXTS.contains(&context), "{context}");
            let got: Vec<_> = possible(context).iter().copied().filter(|id| *id != "-").collect();
            for id in want {
                assert!(got.contains(id), "{context} missing {id}");
            }
            assert_eq!(got.len(), want.len(), "{context}: {got:?}");
        }
    }

    #[test]
    fn saving_preserves_comments_and_section_order() {
        let original = "; my menu\n[group.shared]\nlabel=Tools\nitems=cmd.copy\n\n[meta]\nformat=1\n; single files\n[context.file.single]\norder=grp.shared,cmd.delete\n[context.file.multi]\norder=grp.shared\n";
        let base = Preset::parse(original).unwrap();
        let mut drafts: Vec<_> = CONTEXTS.iter().map(|c| base.for_context(c)).collect();
        drafts[0] = Some(vec![Node::Action("cmd.copy".into())]);
        let text = draft_text(&base, &drafts, Some(original.as_bytes())).unwrap();
        assert!(text.starts_with("; my menu\n[group.shared]"), "{text}");
        assert!(
            text.contains("; single files\n[context.file.single]\norder=cmd.copy\n"),
            "{text}"
        );
        assert!(
            text.contains("[context.file.multi]\norder=grp.shared\n"),
            "{text}"
        );
        assert_eq!(
            Preset::parse(&text).unwrap().for_context(CONTEXTS[0]),
            drafts[0]
        );
        // Removing a context keeps its comment and the shared group.
        drafts[0] = None;
        let text = draft_text(&base, &drafts, Some(original.as_bytes())).unwrap();
        assert!(text.contains("; single files"), "{text}");
        assert!(!text.contains("[context.file.single]"), "{text}");
        assert!(text.contains("[group.shared]"), "{text}");
        assert!(Preset::parse(&text).unwrap().for_context(CONTEXTS[0]).is_none());
    }

    /// Reset-invalid state is base=default with every draft None. Apply must
    /// write the canonical valid preset, never the invalid original text
    /// (preserving it made draft_text fail its own parse, so the reset
    /// could not recover the file at all).
    #[test]
    fn resetting_an_invalid_preset_saves_canonical_valid_text() {
        let drafts: Vec<Option<Vec<Node>>> = vec![None; CONTEXTS.len()];
        for original in [
            // Duplicate command in one context.
            b"[context.file.single]\norder=cmd.copy,cmd.copy\n".as_slice(),
            b"[meta]\nformat=9\n".as_slice(),
            // Not UTF-8 at all.
            b"[meta]\nformat=1\n\xff\xfe".as_slice(),
        ] {
            let text = draft_text(&Preset::default(), &drafts, Some(original)).unwrap();
            assert_eq!(text, Preset::default().to_ini(), "{original:?}");
            Preset::parse(&text).unwrap();
        }
        // Editing after the reset is canonical too: no invalid remainder
        // from an untouched context rides along.
        let mut drafts = drafts;
        drafts[0] = Some(vec![Node::Action("cmd.copy".into())]);
        let original = b"[meta]\nformat=9\n[context.file.multi]\norder=cmd.copy,cmd.copy\n";
        let text = draft_text(&Preset::default(), &drafts, Some(original)).unwrap();
        assert!(!text.contains("format=9"), "{text}");
        assert_eq!(
            Preset::parse(&text).unwrap().for_context(CONTEXTS[0]),
            drafts[0]
        );
    }
}

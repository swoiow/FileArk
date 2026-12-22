//! Declarative menu arrangement, independent of native handles and commands.
use std::collections::{HashMap, HashSet};

pub(super) const CONTEXTS: &[&str] = &[
    "context.file.single",
    "context.file.multi",
    "context.folder.single",
    "context.folder.multi",
    "context.folder.background",
    "context.search",
    "context.search.background",
    "context.home",
    "context.home.background",
    "context.sidebar",
    "context.archive",
    "context.sftp",
    "context.sftp.background",
];

pub(super) const ACTIONS: &[&str] = &[
    "cmd.enter",
    "cmd.open_tab",
    "cmd.new_window",
    "cmd.open_location",
    "cmd.copy",
    "cmd.cut",
    "cmd.paste",
    "cmd.paste_shortcut",
    "cmd.rename",
    "cmd.delete",
    "cmd.rename_several",
    "cmd.copy_path",
    "cmd.copy_sha256",
    "cmd.tags",
    "cmd.remove_tags",
    "cmd.properties",
    "cmd.pin",
    "cmd.unpin",
    "cmd.run_as_admin",
    "cmd.restore_all",
    "cmd.new_folder",
    "cmd.refresh",
    "cmd.terminal",
    "cmd.copy_address",
    "cmd.copy_to_other",
    "cmd.move_to_other",
    "cmd.windows_menu",
    "cmd.folder_options",
    "cmd.home_recent",
    "cmd.home_frequent",
    "cmd.home_cloud",
    "cmd.side_remove",
    "cmd.extract_all",
    "cmd.extract_here",
    "dynamic.view",
    "dynamic.sort",
];
const LIMIT: usize = 128;
const MAX_DEPTH: usize = 3;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Node {
    Action(String),
    Separator,
    Group { label: String, items: Vec<Node> },
}

#[derive(Default)]
pub(super) struct Preset {
    contexts: HashMap<String, Vec<String>>,
    groups: HashMap<String, Group>,
}

#[derive(Default)]
struct Group {
    label: Option<String>,
    items: Option<Vec<String>>,
}

fn names(s: &str) -> Result<Vec<String>, &'static str> {
    let mut ids = Vec::new();
    for id in s.split(',').map(str::trim) {
        if !id.is_empty() {
            ids.push(id.to_string());
        }
    }
    if ids.len() > LIMIT {
        Err("too many entries")
    } else {
        Ok(ids)
    }
}

impl Preset {
    pub(super) fn parse(text: &str) -> Result<Self, &'static str> {
        let mut result = Self::default();
        let mut section = "";
        let mut keys = HashSet::new();
        let mut format_seen = false;
        for line in text.trim_start_matches('\u{feff}').lines().map(str::trim) {
            if line.is_empty() || line.starts_with([';', '#']) {
                continue;
            }
            if let Some(s) = line.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
                if keys.len() >= LIMIT {
                    return Err("too many sections");
                }
                section = s;
                if !keys.insert(s)
                    || !(s == "meta"
                        || CONTEXTS.contains(&s)
                        || s.strip_prefix("group.").is_some_and(|g| {
                            !g.is_empty()
                                && g.len() <= 64
                                && g.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
                        }))
                {
                    return Err("unknown or duplicate section");
                }
                continue;
            }
            let (k, v) = line.split_once('=').ok_or("expected key=value")?;
            let (k, v) = (k.trim(), v.trim());
            match (section, k) {
                ("meta", "format") if v == "1" && !format_seen => {
                    format_seen = true;
                }
                (s, "order") if s.starts_with("context.") => {
                    if result.contexts.insert(s.into(), names(v)?).is_some() {
                        return Err("duplicate order");
                    }
                }
                (s, "label") if s.starts_with("group.") => {
                    let g = result.groups.entry(s[6..].into()).or_default();
                    if v.is_empty()
                        || v.chars().count() > 80
                        || v.chars().any(char::is_control)
                        || g.label.replace(v.into()).is_some()
                    {
                        return Err("invalid group label");
                    }
                }
                (s, "items") if s.starts_with("group.") => {
                    let g = result.groups.entry(s[6..].into()).or_default();
                    if g.items.replace(names(v)?).is_some() {
                        return Err("duplicate group items");
                    }
                }
                _ => return Err("unknown key or format"),
            }
        }
        for g in result.groups.values() {
            if g.label.is_none() || g.items.is_none() {
                return Err("incomplete group");
            }
        }
        // Validate even unused groups. Validation is separate from rendering: unsupported actions may be
        // omitted at runtime, but unknown IDs, repetition and cycles are always configuration errors.
        for ids in result.contexts.values() {
            result.tree(ids)?;
        }
        for id in result.groups.keys() {
            result.tree(&[format!("grp.{id}")])?;
        }
        Ok(result)
    }

    fn tree(&self, ids: &[String]) -> Result<Vec<Node>, &'static str> {
        let mut seen = HashSet::new();
        let mut budget = LIMIT;
        self.expand(ids, 0, &mut seen, &mut budget)
    }

    fn expand(
        &self,
        ids: &[String],
        depth: usize,
        seen: &mut HashSet<String>,
        budget: &mut usize,
    ) -> Result<Vec<Node>, &'static str> {
        if depth > MAX_DEPTH {
            return Err("group nesting too deep or cyclic");
        }
        let mut out = Vec::new();
        for id in ids {
            *budget = budget.checked_sub(1).ok_or("too many entries")?;
            if id == "-" {
                out.push(Node::Separator);
            } else if let Some(g) = id.strip_prefix("grp.") {
                if !seen.insert(id.clone()) {
                    return Err("duplicate or cyclic group");
                }
                let g = self.groups.get(g).ok_or("unknown group")?;
                out.push(Node::Group {
                    label: g.label.clone().ok_or("missing group label")?,
                    items: self.expand(
                        g.items.as_deref().ok_or("missing group items")?,
                        depth + 1,
                        seen,
                        budget,
                    )?,
                });
            } else {
                if !ACTIONS.contains(&id.as_str()) {
                    return Err("unknown action");
                }
                if !seen.insert(id.clone()) {
                    return Err("duplicate action");
                }
                out.push(Node::Action(id.clone()));
            }
        }
        Ok(out)
    }

    pub(super) fn for_context(&self, context: &str) -> Option<Vec<Node>> {
        self.contexts.get(context).and_then(|ids| self.tree(ids).ok())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grouping_and_order_are_declarative() {
        let p = Preset::parse("[context.file.single]\norder=cmd.copy,grp.tools,cmd.windows_menu\n[group.tools]\nlabel=Tools\nitems=cmd.copy_sha256,cmd.tags").unwrap();
        let nodes = p.for_context("context.file.single").unwrap();
        assert_eq!(nodes[0], Node::Action("cmd.copy".into()));
        assert!(
            matches!(&nodes[1], Node::Group { label, items } if label == "Tools" && items.len() == 2)
        );
        assert!(p.for_context("context.folder.single").is_none());
    }

    #[test]
    fn rejects_unknown_ids_duplicates_cycles_and_raw_commands() {
        for text in [
            "[context.file.single]\norder=46",
            "[context.file.single]\norder=cmd.copy,cmd.copy",
            "[context.file.single]\norder=cmd.copy,grp.g\n[group.g]\nlabel=Tools\nitems=cmd.copy",
            "[group.g]\nlabel=Tools\nitems=grp.g",
            "[context.file.single]\norder=grp.missing",
            "[tool.shell]\ncommand=cmd.exe",
            "[meta]\nformat=9",
        ] {
            assert!(Preset::parse(text).is_err(), "{text}");
        }
    }
}

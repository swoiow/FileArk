//! Profiles and color themes stored as plain ini files under `%APPDATA%\filebox`.
//! Pure parsing; the centralized writer owns the native transaction mutex.
//!
//! `settings.ini` holds `[general] profile=<name>` plus one `[profile <name>]` section per
//! profile; `themes\<name>.ini` holds a single `[theme]` section.

use std::path::{Path, PathBuf};

mod migration;
mod writer;
pub use writer::Transaction;

/// A settings file that could not be read or written: which file, and why. `kind` is the wrapped failure's own
/// (`NotFound` for a file not there yet, `InvalidData` for a damaged settings.ini).
#[derive(Debug)]
pub struct SettingsError {
    path: PathBuf,
    source: std::io::Error,
}

impl SettingsError {
    fn new(path: &Path, source: std::io::Error) -> SettingsError {
        SettingsError {
            path: path.to_path_buf(),
            source,
        }
    }

    pub fn invalid_data(path: &Path, reason: &'static str) -> SettingsError {
        Self::new(
            path,
            std::io::Error::new(std::io::ErrorKind::InvalidData, reason),
        )
    }

    pub fn kind(&self) -> std::io::ErrorKind {
        self.source.kind()
    }
}

impl std::fmt::Display for SettingsError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.path.display(), self.source)
    }
}

impl std::error::Error for SettingsError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.source)
    }
}

type Section = (String, Vec<(String, String)>);

/// The format this build writes: `format=` in settings.ini's `[general]` (covering `[keys]`), in a theme's
/// `[theme]`, and as the first line of session.txt. folders.txt is not covered by this constant: it carries
/// its own format (2, for the density field) in the app's session module. A file without one is format 0
/// (0.1.x), which format 1 reads as is: 1 only added keys. A format here only ever adds keys; one from a
/// newer build is read for what this build knows and the rest is kept.
pub const FORMAT: u32 = 1;

/// The format of the data once loaded: the file's own when it is newer, else this build's (older ones are migrated).
pub fn loaded_format(value: Option<&str>) -> u32 {
    value.and_then(|v| v.trim().parse().ok()).unwrap_or(0).max(FORMAT)
}

/// Adds `format=` under the section's header (appending the section if it is missing) when the section has no
/// format key yet; comments, order and line endings are kept. None when there is nothing to add.
pub fn stamp_format(text: &str, section: &str) -> Option<String> {
    if parse_ini(text)
        .iter()
        .any(|(n, k)| n == section && k.iter().any(|(k, _)| k == "format"))
    {
        return None;
    }
    let eol = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let (header, line) = (format!("[{section}]"), format!("format={FORMAT}"));
    let mut lines: Vec<&str> = text.lines().collect();
    match lines.iter().position(|l| l.trim_start_matches('\u{feff}').trim() == header) {
        Some(i) => lines.insert(i + 1, &line),
        None => lines.extend([header.as_str(), line.as_str()]),
    }
    Some(lines.join(eol) + eol)
}

/// Parses ini text into ordered sections; keys before any header go under `""`.
/// Blank lines and lines starting with `;` or `#` are skipped.
pub fn parse_ini(text: &str) -> Vec<Section> {
    let mut out: Vec<Section> = Vec::new();
    let mut cur: Section = (String::new(), Vec::new());
    for line in text.trim_start_matches('\u{feff}').lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with(';') || line.starts_with('#') {
            continue;
        }
        if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            // The unnamed leading section only exists if it has keys.
            if !(cur.0.is_empty() && cur.1.is_empty()) {
                out.push(cur);
            }
            cur = (name.trim().to_string(), Vec::new());
        } else if let Some((k, v)) = line.split_once('=') {
            cur.1.push((k.trim().to_string(), v.trim().to_string()));
        }
    }
    if !(cur.0.is_empty() && cur.1.is_empty()) {
        out.push(cur);
    }
    out
}

/// Inverse of [`parse_ini`] (comments are not preserved). Keys of the unnamed section go first, before any header.
pub fn write_ini(sections: &[Section]) -> String {
    let mut s = String::new();
    for (name, keys) in sections
        .iter()
        .filter(|(n, _)| n.is_empty())
        .chain(sections.iter().filter(|(n, _)| !n.is_empty()))
    {
        if !name.is_empty() {
            s.push_str(&format!("[{name}]\n"));
        }
        for (k, v) in keys {
            s.push_str(&format!("{k}={v}\n"));
        }
        s.push('\n');
    }
    s
}

/// The seeded tests' and fuzz/'s checks on any text as an ini file: trimmed names, keys and values split on the
/// first `=`; a settings file that always has a profile; a theme that round-trips but for its kept unknown keys
/// (a kept `[a=]` line rereads as a section header); a color that is in range or none.
#[cfg(any(test, fuzzing))]
pub fn fuzz_check(text: &str) {
    for (name, keys) in parse_ini(text) {
        assert_eq!(name, name.trim(), "{text:?}");
        assert!(!name.contains('\n'), "{text:?}");
        for (k, v) in keys {
            assert!(
                k == k.trim() && v == v.trim() && !k.contains('='),
                "{text:?}: {k:?}={v:?}"
            );
        }
    }
    assert!(!Settings::from_ini(text).profiles.is_empty(), "{text:?}");
    let t = Theme::from_ini("fuzz", text);
    assert_eq!(t.name, "fuzz", "{text:?}");
    let back = Theme::from_ini("fuzz", &t.to_ini());
    assert_eq!(
        Theme {
            extra: Vec::new(),
            ..back
        },
        Theme {
            extra: Vec::new(),
            ..t
        },
        "{text:?}"
    );
    assert!(parse_color(text).is_none_or(|v| v <= 0xFF_FFFF), "{text:?}");
}

/// `#RRGGBB` to a COLORREF (`0x00BBGGRR`).
pub fn parse_color(s: &str) -> Option<u32> {
    let h = s.trim().strip_prefix('#')?;
    if h.len() != 6 || !h.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let v = u32::from_str_radix(h, 16).ok()?;
    Some(((v & 0xFF) << 16) | (v & 0xFF00) | (v >> 16))
}

/// COLORREF to `#RRGGBB`.
pub fn format_color(c: u32) -> String {
    format!(
        "#{:02X}{:02X}{:02X}",
        c & 0xFF,
        (c >> 8) & 0xFF,
        (c >> 16) & 0xFF
    )
}

fn parse_bool(s: &str) -> Option<bool> {
    match s.trim().to_ascii_lowercase().as_str() {
        "true" => Some(true),
        "false" => Some(false),
        _ => None,
    }
}

/// System colors a Windows contrast theme needs beyond the `Theme` palette (COLORREFs).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Contrast {
    pub highlight_text: u32,
    pub hot: u32,
    pub gray: u32,
    pub button_face: u32,
    pub button_text: u32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Theme {
    pub name: String,
    /// The built-in palette this theme file inherits (`base=light|dark|mac-light|mac-dark`), if it named one.
    /// One level only: a base naming a custom theme (or itself) is ignored, never read from another file.
    pub base: Option<String>,
    /// Valid fields explicitly pinned by an inherited theme file, even when
    /// their values happen to match its current base. Inherited values remain sparse on save.
    pub overrides: Vec<String>,
    pub dark: bool,
    pub mica: bool,
    pub background: u32,
    /// Content cards (list, preview, fields); the window frame, sidebar and header use `background`.
    pub surface: u32,
    pub text: u32,
    pub secondary_text: u32,
    pub accent: u32,
    pub selection: u32,
    pub border: u32,
    pub icon_theme: Option<String>,
    pub font: String,
    pub font_size: i32,
    /// Some only while a Windows contrast theme is on; never read from or written to a theme file.
    pub contrast: Option<Contrast>,
    /// See [`loaded_format`].
    pub format: u32,
    /// What this build does not read, written back as read: unknown `[theme]` keys under `theme`, then other sections.
    pub extra: Vec<Section>,
}

const THEME_KEYS: [&str; 14] = [
    "format",
    "base",
    "dark",
    "mica",
    "background",
    "surface",
    "text",
    "secondary_text",
    "accent",
    "selection",
    "border",
    "icon_theme",
    "font",
    "font_size",
];

/// Mix `a` toward `b` by `t` (0..1), per 0x00BBGGRR channel.
fn mix(a: u32, b: u32, t: f32) -> u32 {
    (0..3).fold(0, |acc, i| {
        let (x, y) = (
            ((a >> (8 * i)) & 0xFF) as f32,
            ((b >> (8 * i)) & 0xFF) as f32,
        );
        acc | (((x + (y - x) * t).round() as u32) << (8 * i))
    })
}

impl Theme {
    /// A built-in palette, every color given: #RRGGBB for background, surface, text, secondary_text, accent,
    /// selection and border.
    fn palette(name: &str, dark: bool, colors: [&str; 7]) -> Theme {
        // Cannot fail: the strings are the #RRGGBB literals in `light`/`dark` below, parsed by the palettes test.
        #[allow(clippy::unwrap_used)]
        let [background, surface, text, secondary_text, accent, selection, border] =
            colors.map(|s| parse_color(s).unwrap());
        Theme {
            name: name.into(),
            base: None,
            overrides: Vec::new(),
            dark,
            mica: true,
            background,
            surface,
            text,
            secondary_text,
            accent,
            selection,
            border,
            icon_theme: None,
            font: "Segoe UI Variable Text".into(),
            font_size: 10,
            contrast: None,
            format: FORMAT,
            extra: Vec::new(),
        }
    }

    // 2026-12-23 decision (Ricky): the Mac-inspired neutral palettes are the default light/dark.
    // secondary_text in light steps two shades darker than the original mac value (#52565D reads
    // 6.09:1 on selection, under the design table's 6.1 spec; #50545B reads 6.28:1). Dark
    // secondary on selection reads 5.13:1 against its 5.0 spec.
    pub fn light() -> Theme {
        Theme::palette(
            "light",
            false,
            ["#F0F1F3", "#FFFFFF", "#202124", "#50545B", "#1762B8", "#DDEBFA", "#D7D9DD"],
        )
    }

    pub fn dark() -> Theme {
        Theme::palette(
            "dark",
            true,
            ["#252628", "#1C1D1F", "#ECEFF4", "#B8BBC2", "#8ABEFF", "#2D455F", "#41434A"],
        )
    }

    /// Alias of `light` under its pre-1.5.6-3 name: one palette, one source of truth. A user's own
    /// edited `mac-light.ini` still loads under this name and wins over the alias.
    pub fn mac_light() -> Theme {
        Theme {
            name: "mac-light".into(),
            ..Theme::light()
        }
    }

    /// Alias of `dark`; see `mac_light`.
    pub fn mac_dark() -> Theme {
        Theme {
            name: "mac-dark".into(),
            ..Theme::dark()
        }
    }

    /// The default palettes are Mac-inspired (2026-12-23), aliases included: they take the
    /// Mica Alt backdrop. A custom theme keeps the main-window backdrop unless it is one of these.
    pub fn mac_inspired(&self) -> bool {
        self.contrast.is_none()
            && matches!(
                self.name.to_ascii_lowercase().as_str(),
                "light" | "dark" | "mac-light" | "mac-dark"
            )
    }

    /// The built-in theme files 1.2.1 wrote (light, dark): selection the accent at 18% over the surface, border the
    /// background 8% toward the text.
    fn stock_1_2_1() -> [String; 2] {
        let old = |name: &str, dark: bool, [b, s, t, st, a]: [&str; 5]| {
            #[allow(clippy::unwrap_used)]
            let c = |x| parse_color(x).unwrap();
            let (sel, border) = (mix(c(s), c(a), 0.18), mix(c(b), c(t), 0.08));
            Theme::palette(
                name,
                dark,
                [b, s, t, st, a, &format_color(sel), &format_color(border)],
            )
            .to_ini()
        };
        [
            old(
                "light",
                false,
                ["#F5F5F7", "#FFFFFF", "#1D1D1F", "#6E6E73", "#0A84FF"],
            ),
            old(
                "dark",
                true,
                ["#1E1E1E", "#262626", "#F2F2F7", "#98989D", "#0A84FF"],
            ),
        ]
    }

    /// A built-in theme file exactly as 1.2.1 wrote it (line endings aside): nothing edited, added or removed.
    fn is_1_2_1_default(text: &str) -> bool {
        let text = text.replace("\r\n", "\n");
        Theme::stock_1_2_1().contains(&text)
    }

    /// The built-in theme files 1.4.0 wrote (light, dark), exactly as written.
    fn stock_1_4() -> [String; 2] {
        [
            Theme::palette(
                "light",
                false,
                ["#F1F3F6", "#FFFFFF", "#192332", "#596270", "#005FB8", "#D9EAFF", "#D5DBE3"],
            )
            .to_ini(),
            Theme::palette(
                "dark",
                true,
                ["#202328", "#282C32", "#F2F5FA", "#AEB9C8", "#67BCFF", "#233E57", "#3B424C"],
            )
            .to_ini(),
        ]
    }

    /// A built-in theme file exactly as 1.4.0 wrote it (line endings aside): unedited files
    /// take the 1.5 palette; anything edited, added or removed is the user's and stays.
    fn is_1_4_default(text: &str) -> bool {
        let text = text.replace("\r\n", "\n");
        Theme::stock_1_4().contains(&text)
    }

    /// The built-in theme files 1.5.x wrote before the Mac-inspired defaults (light, dark), exactly as written.
    fn stock_1_5() -> [String; 2] {
        [
            Theme::palette(
                "light",
                false,
                ["#F5F6F8", "#FFFFFF", "#202A39", "#526075", "#245B9C", "#E8EFF8", "#DFE4EB"],
            )
            .to_ini(),
            Theme::palette(
                "dark",
                true,
                ["#1B212B", "#232B36", "#E8EDF4", "#A2B2C4", "#8AB8E8", "#2A3D55", "#333E4D"],
            )
            .to_ini(),
        ]
    }

    /// A built-in theme file exactly as 1.5.x wrote it (line endings aside): unedited files
    /// take the Mac-inspired defaults; anything edited, added or removed is the user's and stays.
    fn is_1_5_default(text: &str) -> bool {
        let text = text.replace("\r\n", "\n");
        Theme::stock_1_5().contains(&text)
    }

    /// The mac-light/mac-dark files 1.5.6-2 wrote before the palettes became the light/dark
    /// defaults, exactly as written. The light one differs from today's default only in
    /// secondary_text (#52565D, before the contrast step to #50545B).
    fn stock_mac() -> [String; 2] {
        [
            Theme::palette(
                "mac-light",
                false,
                ["#F0F1F3", "#FFFFFF", "#202124", "#52565D", "#1762B8", "#DDEBFA", "#D7D9DD"],
            )
            .to_ini(),
            Theme::palette(
                "mac-dark",
                true,
                ["#252628", "#1C1D1F", "#ECEFF4", "#B8BBC2", "#8ABEFF", "#2D455F", "#41434A"],
            )
            .to_ini(),
        ]
    }

    /// A mac-*.ini file exactly as 1.5.6-2 wrote it (line endings aside): unedited, it is
    /// removed so the alias resolves to the default palette; edited, it is the user's and stays.
    fn is_stock_mac(text: &str) -> bool {
        let text = text.replace("\r\n", "\n");
        Theme::stock_mac().contains(&text)
    }

    /// A theme file written by an earlier version with its built-in values unchanged (no `surface` key).
    fn is_legacy_default(text: &str) -> bool {
        let t = Theme::from_ini("", text);
        let colors = [t.background, t.text, t.secondary_text, t.accent, t.selection, t.border]
            .map(format_color);
        let old = [
            ["#FFFFFF", "#1B1B1B", "#6B6B6B", "#0067C0", "#CCE4F7", "#E5E5E5"],
            ["#202020", "#FFFFFF", "#A0A0A0", "#4CC2FF", "#3A3A3A", "#333333"],
        ];
        !text.contains("surface")
            && t.icon_theme.is_none()
            && t.font_size == 9
            && old.iter().any(|o| colors == *o)
    }

    /// Starts from the `base=` built-in (or the dark/light builtin per the `dark` key), then applies present keys.
    /// Unparseable values are ignored.
    pub fn from_ini(name: &str, text: &str) -> Theme {
        let sections = parse_ini(text);
        let keys: &[(String, String)] =
            sections.iter().find(|(n, _)| n == "theme").map_or(&[], |(_, k)| k.as_slice());
        let get = |key: &str| keys.iter().rev().find(|(k, _)| k == key).map(|(_, v)| v.as_str());
        // `base=` names a built-in palette to inherit, one level only: a base naming a custom
        // theme or this theme itself is ignored (no file is read for it), falling back to the
        // `dark` key's palette as before. Present keys then override the inherited values.
        let base = get("base").map(|v| v.trim().to_ascii_lowercase()).filter(|b| {
            matches!(b.as_str(), "light" | "dark" | "mac-light" | "mac-dark")
                && !b.eq_ignore_ascii_case(name)
        });
        let mut t = match base.as_deref() {
            Some("light" | "mac-light") => Theme::light(),
            Some("dark" | "mac-dark") => Theme::dark(),
            _ => {
                let default_dark =
                    !matches!(name.to_ascii_lowercase().as_str(), "light" | "mac-light");
                let dark = get("dark").and_then(parse_bool).unwrap_or(default_dark);
                if dark { Theme::dark() } else { Theme::light() }
            }
        };
        t.name = name.to_string();
        t.base = base;
        if let Some(d) = get("dark").and_then(parse_bool) {
            t.dark = d;
        }
        let color = |key: &str, slot: &mut u32| {
            if let Some(c) = get(key).and_then(parse_color) {
                *slot = c;
            }
        };
        if let Some(b) = get("mica").and_then(parse_bool) {
            t.mica = b;
        }
        color("background", &mut t.background);
        // A valid base owns the inherited surface; changing its background must not change it.
        // Only legacy standalone files inherit their missing surface from their specified background.
        if let Some(c) = get("surface").and_then(parse_color) {
            t.surface = c;
        } else if t.base.is_none() && get("surface").is_none() {
            color("background", &mut t.surface);
        }
        color("text", &mut t.text);
        color("secondary_text", &mut t.secondary_text);
        color("accent", &mut t.accent);
        color("selection", &mut t.selection);
        color("border", &mut t.border);
        // A folder name under `icons\`, nothing more: a path here (`\\host\share`, `..\..`, `C:\x`) would make every
        // start read icons from wherever a shared theme file points.
        let one_name = |v: &&str| {
            matches!(
                Path::new(v).components().collect::<Vec<_>>()[..],
                [std::path::Component::Normal(_)]
            )
        };
        if let Some(v) = get("icon_theme").filter(one_name) {
            t.icon_theme = Some(v.to_string());
        }
        if let Some(v) = get("font").filter(|v| !v.is_empty()) {
            t.font = v.to_string();
        }
        if let Some(n) = get("font_size").and_then(|v| v.parse::<i32>().ok()) {
            t.font_size = n.clamp(6, 72); // sizes are multiplied by the display scale: a huge one overflows
        }
        if t.base.is_some() {
            // Keep valid, explicitly supplied keys, including same-value pins; discard invalid
            // overrides rather than converting their inherited fallback to an explicit value.
            t.overrides = THEME_KEYS
                .iter()
                .filter(|&&key| match key {
                    "dark" | "mica" => get(key).and_then(parse_bool).is_some(),
                    "background" | "surface" | "text" | "secondary_text" | "accent"
                    | "selection" | "border" => get(key).and_then(parse_color).is_some(),
                    "font" => get(key).is_some_and(|v| !v.is_empty()),
                    "font_size" => get(key).and_then(|v| v.parse::<i32>().ok()).is_some(),
                    "icon_theme" => get(key).filter(one_name).is_some(),
                    _ => false,
                })
                .map(|key| (*key).to_string())
                .collect();
        }
        t.format = loaded_format(get("format"));
        let unknown: Vec<(String, String)> = keys
            .iter()
            .filter(|(k, _)| !THEME_KEYS.contains(&k.as_str()))
            .cloned()
            .collect();
        if !unknown.is_empty() {
            t.extra.push(("theme".into(), unknown));
        }
        t.extra.extend(sections.iter().filter(|(n, _)| n != "theme").cloned());
        t
    }

    fn palette_fields(&self) -> Vec<(String, String)> {
        let mut k = vec![
            ("dark".to_string(), self.dark.to_string()),
            ("mica".to_string(), self.mica.to_string()),
            ("background".to_string(), format_color(self.background)),
            ("surface".to_string(), format_color(self.surface)),
            ("text".to_string(), format_color(self.text)),
            (
                "secondary_text".to_string(),
                format_color(self.secondary_text),
            ),
            ("accent".to_string(), format_color(self.accent)),
            ("selection".to_string(), format_color(self.selection)),
            ("border".to_string(), format_color(self.border)),
        ];
        if let Some(i) = &self.icon_theme {
            k.push(("icon_theme".into(), i.clone()));
        }
        k.push(("font".into(), self.font.clone()));
        k.push(("font_size".into(), self.font_size.to_string()));
        k
    }

    pub fn to_ini(&self) -> String {
        let mut k = vec![("format".to_string(), self.format.to_string())];
        let fields = self.palette_fields();
        if let Some(b) = &self.base {
            k.push(("base".to_string(), b.clone()));
            let inherited = match b.as_str() {
                "light" | "mac-light" => Some(Theme::light()),
                "dark" | "mac-dark" => Some(Theme::dark()),
                _ => None,
            }
            .map(|theme| theme.palette_fields());
            k.extend(fields.into_iter().filter(|(key, value)| {
                self.overrides.contains(key)
                    || inherited
                        .as_ref()
                        .is_none_or(|base| !base.iter().any(|(k, v)| k == key && v == value))
            }));
        } else {
            k.extend(fields);
        }
        k.extend(self.extra.iter().filter(|(n, _)| n == "theme").flat_map(|(_, k)| k.clone()));
        let mut sections = vec![("theme".to_string(), k)];
        sections.extend(self.extra.iter().filter(|(n, _)| n != "theme").cloned());
        write_ini(&sections)
    }
}

/// The shell's Home ("Inicio"): Quick Access pins and recent files. The default start folder.
pub const HOME_START: &str = "shell:::{F874310E-B6B7-47DC-BC84-B9E6B38F5903}";

/// The corner radius a profile gets when `corner_radius` is absent (sparse: the default is not written).
pub const CORNER_RADIUS_DEFAULT: u32 = 3;

/// A corner radius in DIP as the settings accept it: 0 (square), 3 or 6; anything else is the default.
pub fn valid_corner_radius(dip: u32) -> u32 {
    match dip {
        0 | 3 | 6 => dip,
        _ => CORNER_RADIUS_DEFAULT,
    }
}

/// How Filebox's Open terminal command launches a local folder.
/// Auto preserves the existing Windows Terminal → Command Prompt preference.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TerminalKind {
    #[default]
    Auto,
    Bash,
    PowerShell,
    Cmd,
    WindowsTerminal,
}

impl TerminalKind {
    pub fn key(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Bash => "bash",
            Self::PowerShell => "powershell",
            Self::Cmd => "cmd",
            Self::WindowsTerminal => "wt",
        }
    }

    pub fn parse(value: &str) -> Self {
        match value.trim().to_ascii_lowercase().as_str() {
            "bash" => Self::Bash,
            "powershell" => Self::PowerShell,
            "cmd" => Self::Cmd,
            "wt" => Self::WindowsTerminal,
            _ => Self::Auto,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Profile {
    pub name: String,
    pub start: String,
    pub theme: String,
    pub view: String,
    pub show_tree: bool,
    pub show_preview: bool,
    pub tree_width: i32,
    pub preview_width: i32,
    pub show_hidden: bool,
    pub show_extensions: bool,
    pub single_click: bool,
    /// Reopen the last session's tabs at a plain launch.
    pub restore_tabs: bool,
    /// Win+E, the taskbar icon and Start open a new window while one is open, as Explorer does; off: a tab.
    pub win_e_window: bool,
    /// When true, open Filebox's compact/preset menu first, with Windows
    /// commands behind its explicit Windows menu entry.
    pub collapse_windows_menu: bool,
    pub context_menu_view: bool,
    pub context_menu_sort: bool,
    /// Terminal used for every Filebox Open terminal command.
    pub terminal: TerminalKind,
    /// Stream boundary diagnostics to filebox-diag.log (the ring buffer records either way;
    /// see diag). Off by default; FILEBOX_DIAG=1 forces it for a live capture.
    pub diag_log: bool,
    pub search_delay_ms: u32,
    pub hover_preview_ms: u32,
    /// "hover" or "always": when single-click mode underlines item names.
    pub underline_titles: String,
    pub show_recent: bool,
    pub show_frequent: bool,
    /// Home lists cloud files from the Microsoft account (shared with the user, recent on another device), as
    /// Explorer's "Show files from Office.com".
    pub show_cloud_files: bool,
    pub show_status: bool,
    /// Optional content heading below the command bar (not the window caption).
    pub show_folder_title: bool,
    pub preview_handlers: bool,
    pub item_checkboxes: bool,
    /// Hidden items that are also system files (protected) show only when this and `show_hidden` are on.
    pub show_protected: bool,
    /// List and sidebar rows at 22 px instead of 28 (Explorer's "Decrease space between items").
    pub compact_view: bool,
    /// Semantic density preset name: compact | balanced | gallery | roomy.
    /// Empty means derive from `compact_view` (the pre-preset setting).
    pub density: String,
    /// Corner radius in DIP for cards, fields, pills and tabs: 0, 3 or 6 (see `valid_corner_radius`).
    /// The default (3) is not written to settings.ini.
    pub corner_radius: u32,
    /// File icons everywhere, never thumbnails.
    pub never_thumbnails: bool,
    /// Hide idle names only in picture-only icon galleries. Focused,
    /// selected and hovered files keep names; other views ignore this.
    pub hide_gallery_names: bool,
    /// The window title shows the folder's full path.
    pub full_path_title: bool,
    /// Pop-up description (type, size, date) when the pointer rests on an item.
    pub item_tips: bool,
    pub search_system: bool,
    pub search_archives: bool,
    /// Plain words also match file contents where the Windows index does not answer (read from disk: slow).
    pub search_contents: bool,
    /// Opt-in: once a day, ask GitHub for the latest release; its notice can install it (see `update`).
    pub check_updates: bool,
    /// After a Paste that copies files, read each copy back and say whether any differs from its source (off by default).
    pub verify_copies: bool,
    /// The folder tree opens the way to the current folder. None (the key absent): follow Explorer's own option.
    pub expand_to_folder: Option<bool>,
    pub bookmarks: Vec<(String, String)>,
    /// Keys this build does not read, written back as read.
    pub extra: Vec<(String, String)>,
}

impl Profile {
    pub fn default_profile() -> Profile {
        Profile {
            name: "default".into(),
            start: HOME_START.into(),
            theme: "dark".into(),
            view: "details".into(),
            show_tree: false,
            show_preview: false,
            tree_width: 0, // 0 = Auto: the solver decides
            preview_width: 0,
            show_hidden: false,
            show_extensions: true,
            single_click: false,
            restore_tabs: false,
            win_e_window: false,
            collapse_windows_menu: false,
            context_menu_view: false,
            context_menu_sort: false,
            terminal: TerminalKind::Auto,
            diag_log: false,
            search_delay_ms: 250,
            hover_preview_ms: 2000,
            underline_titles: "hover".into(),
            show_recent: true,
            show_frequent: true,
            show_cloud_files: true,
            show_status: true,
            show_folder_title: false,
            preview_handlers: true,
            item_checkboxes: false,
            show_protected: false,
            compact_view: false,
            density: String::new(),
            corner_radius: CORNER_RADIUS_DEFAULT,
            never_thumbnails: false,
            hide_gallery_names: false,
            full_path_title: false,
            item_tips: true,
            search_system: true,
            search_archives: false,
            search_contents: false,
            check_updates: false,
            verify_copies: false,
            expand_to_folder: None,
            // The sidebar's Favorites come from Quick Access with the shell's names; bookmarks are the user's own.
            bookmarks: Vec::new(),
            extra: Vec::new(),
        }
    }

    fn to_section(&self) -> Section {
        let mut k = vec![
            ("start".to_string(), self.start.clone()),
            ("theme".to_string(), self.theme.clone()),
            ("view".to_string(), self.view.clone()),
            ("show_tree".to_string(), self.show_tree.to_string()),
            ("show_preview".to_string(), self.show_preview.to_string()),
            ("tree_width".to_string(), self.tree_width.to_string()),
            ("preview_width".to_string(), self.preview_width.to_string()),
            ("show_hidden".to_string(), self.show_hidden.to_string()),
            (
                "show_extensions".to_string(),
                self.show_extensions.to_string(),
            ),
            ("single_click".to_string(), self.single_click.to_string()),
            ("restore_tabs".to_string(), self.restore_tabs.to_string()),
            ("win_e_window".to_string(), self.win_e_window.to_string()),
            (
                "collapse_windows_menu".to_string(),
                self.collapse_windows_menu.to_string(),
            ),
            (
                "context_menu_view".to_string(),
                self.context_menu_view.to_string(),
            ),
            (
                "context_menu_sort".to_string(),
                self.context_menu_sort.to_string(),
            ),
            ("terminal".to_string(), self.terminal.key().to_string()),
            ("diag_log".to_string(), self.diag_log.to_string()),
            (
                "search_delay_ms".to_string(),
                self.search_delay_ms.to_string(),
            ),
            (
                "hover_preview_ms".to_string(),
                self.hover_preview_ms.to_string(),
            ),
            (
                "underline_titles".to_string(),
                self.underline_titles.clone(),
            ),
            ("show_recent".to_string(), self.show_recent.to_string()),
            ("show_frequent".to_string(), self.show_frequent.to_string()),
            (
                "show_cloud_files".to_string(),
                self.show_cloud_files.to_string(),
            ),
            ("show_status".to_string(), self.show_status.to_string()),
            (
                "show_folder_title".to_string(),
                self.show_folder_title.to_string(),
            ),
            (
                "preview_handlers".to_string(),
                self.preview_handlers.to_string(),
            ),
            (
                "item_checkboxes".to_string(),
                self.item_checkboxes.to_string(),
            ),
            (
                "show_protected".to_string(),
                self.show_protected.to_string(),
            ),
            ("compact_view".to_string(), self.compact_view.to_string()),
            ("density".to_string(), self.density.clone()),
            (
                "never_thumbnails".to_string(),
                self.never_thumbnails.to_string(),
            ),
            (
                "hide_gallery_names".to_string(),
                self.hide_gallery_names.to_string(),
            ),
            (
                "full_path_title".to_string(),
                self.full_path_title.to_string(),
            ),
            ("item_tips".to_string(), self.item_tips.to_string()),
            ("search_system".to_string(), self.search_system.to_string()),
            (
                "search_archives".to_string(),
                self.search_archives.to_string(),
            ),
            (
                "search_contents".to_string(),
                self.search_contents.to_string(),
            ),
            ("check_updates".to_string(), self.check_updates.to_string()),
            ("verify_copies".to_string(), self.verify_copies.to_string()),
        ];
        // Sparse: only a non-default corner radius is written.
        k.extend(
            (valid_corner_radius(self.corner_radius) != CORNER_RADIUS_DEFAULT)
                .then(|| ("corner_radius".to_string(), self.corner_radius.to_string())),
        );
        k.extend(self.expand_to_folder.map(|v| ("expand_to_folder".to_string(), v.to_string())));
        k.extend(self.bookmarks.iter().map(|(l, t)| (format!("bookmark.{l}"), t.clone())));
        k.extend(self.extra.iter().cloned());
        (format!("profile {}", self.name), k)
    }

    /// The changed serialized profile keys, for the dialog's single atomic write.
    /// Optional settings unset by the dialog are encoded empty; the parser treats
    /// an empty expand_to_folder as no override and an empty corner_radius as the
    /// default. The dialog does not edit bookmarks.
    pub fn changed_keys(&self, old: &Profile) -> Vec<(String, String)> {
        let before = old.to_section().1;
        let after = self.to_section().1;
        let mut changes: Vec<_> = after
            .iter()
            .filter(|(key, value)| !before.iter().any(|(k, v)| k == key && v == value))
            .cloned()
            .collect();
        if old.expand_to_folder.is_some() && self.expand_to_folder.is_none() {
            changes.push(("expand_to_folder".into(), String::new()));
        }
        // Back to the default: the sparse key is unset (empty), not written as 3.
        if valid_corner_radius(old.corner_radius) != CORNER_RADIUS_DEFAULT
            && valid_corner_radius(self.corner_radius) == CORNER_RADIUS_DEFAULT
        {
            changes.push(("corner_radius".into(), String::new()));
        }
        changes
    }

    /// Missing keys take the default profile's values, except bookmarks (only those listed).
    fn from_section(name: &str, keys: &[(String, String)]) -> Profile {
        let mut p = Profile {
            name: name.to_string(),
            bookmarks: Vec::new(),
            ..Profile::default_profile()
        };
        for (k, v) in keys {
            match k.as_str() {
                "start" => p.start = v.clone(),
                "theme" => p.theme = v.clone(),
                "view" => p.view = v.clone(),
                "show_tree" => p.show_tree = parse_bool(v).unwrap_or(p.show_tree),
                "show_preview" => p.show_preview = parse_bool(v).unwrap_or(p.show_preview),
                "tree_width" => p.tree_width = v.parse().unwrap_or(p.tree_width),
                "preview_width" => p.preview_width = v.parse().unwrap_or(p.preview_width),
                "show_hidden" => p.show_hidden = parse_bool(v).unwrap_or(p.show_hidden),
                "show_extensions" => p.show_extensions = parse_bool(v).unwrap_or(p.show_extensions),
                "single_click" => p.single_click = parse_bool(v).unwrap_or(p.single_click),
                "restore_tabs" => p.restore_tabs = parse_bool(v).unwrap_or(p.restore_tabs),
                // Retired: directory identity is now an unconditional navigation invariant.
                "tab_reuse" => {}
                "win_e_window" => p.win_e_window = parse_bool(v).unwrap_or(p.win_e_window),
                "collapse_windows_menu" => {
                    p.collapse_windows_menu = parse_bool(v).unwrap_or(p.collapse_windows_menu)
                }
                "context_menu_view" => {
                    p.context_menu_view = parse_bool(v).unwrap_or(p.context_menu_view)
                }
                "context_menu_sort" => {
                    p.context_menu_sort = parse_bool(v).unwrap_or(p.context_menu_sort)
                }
                "terminal" => p.terminal = TerminalKind::parse(v),
                "diag_log" => p.diag_log = parse_bool(v).unwrap_or(p.diag_log),
                "search_delay_ms" => p.search_delay_ms = v.parse().unwrap_or(p.search_delay_ms),
                "hover_preview_ms" => {
                    p.hover_preview_ms =
                        v.parse().map_or(p.hover_preview_ms, |n: u32| n.clamp(200, 10000))
                }
                "underline_titles" => {
                    p.underline_titles = if v.trim().eq_ignore_ascii_case("always") {
                        "always"
                    } else {
                        "hover"
                    }
                    .into()
                }
                "show_recent" => p.show_recent = parse_bool(v).unwrap_or(p.show_recent),
                "show_frequent" => p.show_frequent = parse_bool(v).unwrap_or(p.show_frequent),
                "show_cloud_files" => {
                    p.show_cloud_files = parse_bool(v).unwrap_or(p.show_cloud_files)
                }
                "show_status" => p.show_status = parse_bool(v).unwrap_or(p.show_status),
                "show_folder_title" => {
                    p.show_folder_title = parse_bool(v).unwrap_or(p.show_folder_title)
                }
                "preview_handlers" => {
                    p.preview_handlers = parse_bool(v).unwrap_or(p.preview_handlers)
                }
                "item_checkboxes" => p.item_checkboxes = parse_bool(v).unwrap_or(p.item_checkboxes),
                "show_protected" => p.show_protected = parse_bool(v).unwrap_or(p.show_protected),
                "compact_view" => p.compact_view = parse_bool(v).unwrap_or(p.compact_view),
                "density" => p.density = v.trim().to_lowercase(),
                "corner_radius" => {
                    p.corner_radius =
                        v.trim().parse().map(valid_corner_radius).unwrap_or(CORNER_RADIUS_DEFAULT)
                }
                "never_thumbnails" => {
                    p.never_thumbnails = parse_bool(v).unwrap_or(p.never_thumbnails)
                }
                "hide_gallery_names" => {
                    p.hide_gallery_names = parse_bool(v).unwrap_or(p.hide_gallery_names)
                }
                "full_path_title" => p.full_path_title = parse_bool(v).unwrap_or(p.full_path_title),
                "item_tips" => p.item_tips = parse_bool(v).unwrap_or(p.item_tips),
                "search_system" => p.search_system = parse_bool(v).unwrap_or(p.search_system),
                "search_archives" => p.search_archives = parse_bool(v).unwrap_or(p.search_archives),
                "search_contents" => p.search_contents = parse_bool(v).unwrap_or(p.search_contents),
                "check_updates" => p.check_updates = parse_bool(v).unwrap_or(p.check_updates),
                "verify_copies" => p.verify_copies = parse_bool(v).unwrap_or(p.verify_copies),
                "expand_to_folder" => p.expand_to_folder = parse_bool(v),
                _ => match k.strip_prefix("bookmark.") {
                    Some(label) => p.bookmarks.push((label.to_string(), v.clone())),
                    None => p.extra.push((k.clone(), v.clone())),
                },
            }
        }
        p
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    pub active: String,
    pub profiles: Vec<Profile>,
    pub themes: Vec<Theme>,
    /// The `[keys]` section: `cmd.name=Ctrl+T` accelerator overrides, kept as written.
    pub keys: Vec<(String, String)>,
    /// `[general] language=`: `system`, or a code with a table (`en`, `es`, `ar`, `zh`, a `lang\<code>.ini`). Applies at the next start.
    pub language: String,
    /// settings.ini's; see [`loaded_format`].
    pub format: u32,
    /// What this build does not read, written back as read: unknown `[general]` keys under `general`, then other sections.
    pub extra: Vec<Section>,
}

impl Default for Settings {
    fn default() -> Settings {
        Settings {
            active: "default".into(),
            profiles: vec![Profile::default_profile()],
            themes: vec![Theme::light(), Theme::dark()],
            keys: Vec::new(),
            language: "system".into(),
            format: FORMAT,
            extra: Vec::new(),
        }
    }
}

/// `%APPDATA%\filebox`, or `<temp>\filebox` when APPDATA is unset.
pub fn dir() -> PathBuf {
    std::env::var_os("APPDATA")
        .map_or_else(std::env::temp_dir, PathBuf::from)
        .join(crate::PRODUCT_DIR)
}

/// A former profile needs import only when no Filebox profile exists.
pub fn legacy_profile_pending() -> bool {
    std::env::var_os("APPDATA").is_some_and(|p| {
        let root = PathBuf::from(p);
        root.is_absolute()
            && std::fs::symlink_metadata(root.join(crate::PRODUCT_DIR))
                .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
            && !std::fs::symlink_metadata(root.join(migration::LEGACY))
                .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
    })
}

/// Serialize migration across all cooperating Filebox startups. Only the
/// user's explicit AppData root is eligible (never a shared temp fallback).
pub fn migrate_legacy_profile() -> Result<bool, SettingsError> {
    let Some(root) = std::env::var_os("APPDATA").map(PathBuf::from) else {
        return Ok(false);
    };
    if !legacy_profile_pending() {
        return Ok(false);
    }
    let _transaction = transaction(&root)?;
    migration::migrate_at(&root).map_err(|e| SettingsError::new(&root, e))
}

/// Acquire the settings-directory writer before reading or modifying
/// any configuration. The lock is shared by all cooperating processes.
pub fn transaction(root: &Path) -> Result<Transaction, SettingsError> {
    writer::lock(root)
}

/// Atomic publication, including the resolved destination of a file symlink.
/// Read-modify-write callers must hold a configuration transaction from
/// before their read until this returns.
pub fn write_atomic(path: &Path, text: impl AsRef<[u8]>) -> Result<(), SettingsError> {
    writer::publish(path, text.as_ref()).map_err(|e| SettingsError::new(path, e))
}

/// Bounded byte read for persisted configuration formats. A file over
/// budget is distinct from damaged data; callers must not replace it as
/// though it were empty. Check the open handle, then cap the actual read
/// as well, because the file can grow after the metadata check.
pub fn read_bytes_limited(path: &Path, limit: usize) -> Result<Vec<u8>, SettingsError> {
    use std::io::Read;
    let too_large = || {
        SettingsError::new(
            path,
            std::io::Error::new(
                std::io::ErrorKind::FileTooLarge,
                "configuration exceeds read budget",
            ),
        )
    };
    let file = std::fs::File::open(path).map_err(|e| SettingsError::new(path, e))?;
    if file.metadata().map_err(|e| SettingsError::new(path, e))?.len() > limit as u64 {
        return Err(too_large());
    }
    let mut bytes = Vec::new();
    file.take(limit.saturating_add(1) as u64)
        .read_to_end(&mut bytes)
        .map_err(|e| SettingsError::new(path, e))?;
    if bytes.len() > limit {
        return Err(too_large());
    }
    Ok(bytes)
}

/// Strict UTF-8 adapter for formats that cannot recover individual records.
pub fn read_limited(path: &Path, limit: usize) -> Result<String, SettingsError> {
    String::from_utf8(read_bytes_limited(path, limit)?).map_err(|e| {
        SettingsError::new(
            path,
            std::io::Error::new(std::io::ErrorKind::InvalidData, e),
        )
    })
}

fn theme_path(dir: &Path, name: &str) -> PathBuf {
    dir.join("themes").join(format!("{name}.ini"))
}

/// The profile theme name that follows Windows' app mode.
pub const SYSTEM_THEME: &str = "system";

/// `system` follows Windows' app mode; any other name is a theme of its own.
pub fn resolve_theme_name(name: &str, apps_dark: bool) -> &str {
    if name.eq_ignore_ascii_case(SYSTEM_THEME) {
        if apps_dark { "dark" } else { "light" }
    } else if name.eq_ignore_ascii_case("mac-system") {
        if apps_dark { "mac-dark" } else { "mac-light" }
    } else {
        name
    }
}

/// The text of settings.ini: UTF-8 (with or without a mark), UTF-16 with its mark, else the ANSI code page (an older
/// Notepad's default, where one accented letter is no UTF-8), which the next save writes as UTF-8.
pub fn decode(bytes: &[u8]) -> String {
    let utf16 = |b: &[u8], f: fn([u8; 2]) -> u16| {
        String::from_utf16_lossy(&b.as_chunks::<2>().0.iter().map(|c| f(*c)).collect::<Vec<u16>>())
    };
    match bytes {
        [0xff, 0xfe, rest @ ..] => utf16(rest, u16::from_le_bytes),
        [0xfe, 0xff, rest @ ..] => utf16(rest, u16::from_be_bytes),
        _ => std::str::from_utf8(bytes)
            .map_or_else(|_| crate::dragdrop::ansi_to_string(bytes), str::to_string),
    }
}

/// settings.ini holds something that cannot be read as settings: text (`decode`) with a line other than a comment but
/// none of its sections (`[general]`, `[keys]`, `[profile ...]`) holding a key. An empty file, or one of comments
/// only, is not damaged.
pub fn is_damaged(bytes: &[u8]) -> bool {
    let text = decode(bytes);
    let known = |(n, k): &Section| {
        !k.is_empty() && (n == "general" || n == "keys" || n.starts_with("profile "))
    };
    let content = text
        .lines()
        .map(|l| l.trim_matches(|c: char| c.is_whitespace() || c == '\u{feff}'))
        .any(|l| !l.is_empty() && !l.starts_with([';', '#']));
    content && !parse_ini(&text).iter().any(known)
}

/// settings.ini's text (`decode`); InvalidData when it is damaged (`is_damaged`).
pub fn read_settings(path: &Path) -> Result<String, SettingsError> {
    let bytes = std::fs::read(path).map_err(|e| SettingsError::new(path, e))?;
    if is_damaged(&bytes) {
        return Err(SettingsError::new(
            path,
            std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "settings.ini cannot be read as settings",
            ),
        ));
    }
    Ok(decode(&bytes))
}

/// settings.ini's text for a change the user makes: a damaged file counts as empty once its copy is kept
/// (`Settings::keep_damaged`), so the change is saved; without that copy it is an error, and the file stays.
pub fn text_to_change(dir: &Path) -> Result<String, SettingsError> {
    let path = dir.join("settings.ini");
    match read_settings(&path) {
        Err(e) if e.kind() == std::io::ErrorKind::InvalidData => {
            Settings::keep_damaged(dir);
            let bad = dir.join("settings.ini.bad");
            let kept = std::fs::read(&bad).map_err(|e| SettingsError::new(&bad, e))?;
            let now = std::fs::read(&path).map_err(|e| SettingsError::new(&path, e))?;
            if kept == now {
                Ok(String::new())
            } else {
                Err(e)
            }
        }
        read => read,
    }
}

/// The file's own line ending, so a hand-edited CRLF file stays CRLF.
fn eol(text: &str) -> &'static str {
    if text.contains("\r\n") { "\r\n" } else { "\n" }
}

/// The section a line opens, read as `parse_ini` reads it: a whole `[...]` line, the file's first line carrying
/// the mark `parse_ini` strips. The name inside is trimmed; `[`, `]`, `;`, `#` and `=` in it are plain name.
fn ini_header(line: &str, first: bool) -> Option<String> {
    let line = if first {
        line.trim_start_matches('\u{feff}')
    } else {
        line
    };
    line.trim()
        .strip_prefix('[')
        .and_then(|l| l.strip_suffix(']'))
        .map(|n| n.trim().to_string())
}

/// Sets `key=value` in `[section]` of ini text, keeping every other line (comments included). An existing key is
/// changed where it is, with its spacing around `=`; a new one goes right under the section's header.
pub fn set_ini_key(text: &str, section: &str, key: &str, value: &str) -> String {
    let is_section = |n: &str| match (n.strip_prefix("profile "), section.strip_prefix("profile "))
    {
        (Some(a), Some(b)) => a.trim() == b.trim(),
        _ => n == section,
    };
    let mut out: Vec<String> = Vec::new();
    let (mut inside, mut done, mut under, mut changed) = (false, false, None, false);
    for (i, line) in text.lines().enumerate() {
        if let Some(name) = ini_header(line, i == 0) {
            inside = is_section(&name);
            out.push(line.to_string());
            if inside && under.is_none() {
                under = Some(out.len());
            }
            continue;
        }
        if inside
            && let Some((k, rest)) = line.split_once('=').filter(|(k, _)| {
                if section == "keys" {
                    k.trim().eq_ignore_ascii_case(key)
                } else {
                    k.trim() == key
                }
            })
        {
            if !done {
                changed = rest.trim() != value;
                let lead = k.len() + 1 + rest.len() - rest.trim_start().len();
                out.push(format!("{}{value}", &line[..lead]));
                done = true;
            } else {
                changed = true; // later duplicates of the key are dropped
            }
            continue;
        }
        out.push(line.to_string());
    }
    if !done {
        changed = true;
        match under {
            Some(i) => out.insert(i, format!("{key}={value}")),
            None => out.extend([format!("[{section}]"), format!("{key}={value}")]),
        }
    }
    if !changed {
        return text.to_string();
    }
    let eol = eol(text);
    out.join(eol) + eol
}

/// Drops `key=...` lines from `[section]` of ini text, keeping every other line.
pub fn remove_ini_key(text: &str, section: &str, key: &str) -> String {
    let norm = |n: &str| {
        n.strip_prefix("profile ")
            .map_or_else(|| n.to_string(), |p| format!("profile {}", p.trim()))
    };
    let mut inside = false;
    let mut removed = false;
    let mut out: Vec<&str> = Vec::new();
    for (i, line) in text.lines().enumerate() {
        if let Some(name) = ini_header(line, i == 0) {
            inside = norm(&name) == norm(section);
        } else if inside
            && line.split_once('=').is_some_and(|(k, _)| {
                if section == "keys" {
                    k.trim().eq_ignore_ascii_case(key)
                } else {
                    k.trim() == key
                }
            })
        {
            removed = true;
            continue;
        }
        out.push(line);
    }
    if !removed {
        return text.to_string();
    }
    let eol = eol(text);
    out.join(eol) + eol
}

/// A single targeted edit transaction for settings.ini. Keep unknown keys,
/// comments and line endings, and never write a newer format. A transaction
/// whose result equals the file (or that only deletes from a missing or
/// damaged file) writes nothing: deleting a key never creates or clears a file.
pub fn edit_keys(dir: &Path, edits: &[(&str, &str, Option<&str>)]) -> Result<(), SettingsError> {
    if edits.is_empty() {
        return Ok(());
    }
    let path = dir.join("settings.ini");
    let invalid = |reason| {
        SettingsError::new(
            &path,
            std::io::Error::new(std::io::ErrorKind::InvalidData, reason),
        )
    };
    // Validate before touching the file, so an injection attempt is refused
    // even when the file is missing or the edit would be a no-op. The domain
    // is `parse_ini`'s own: `;`/`#` comment only at a line's start and a
    // header is a whole `[...]` line, so those marks inside a section or a
    // key (a bookmark label like "Report #1" or "[draft] notes; v2") read
    // back as written, and a section name is written inside `[...]`, where
    // `[`, `]`, `;`, `#` and `=` are plain name. What cannot read back is
    // refused: a control (a forged line), `=` in a key (the first one
    // splits key from value), a key opening with `;`/`#` (a comment), edge
    // whitespace `parse_ini` trims away, and a key opening with `[` whose
    // value ends with `]` (the whole line then reads as a section header).
    for &(section, key, value) in edits {
        if section.is_empty()
            || section.trim() != section
            || section.chars().any(char::is_control)
            || key.is_empty()
            || key.trim() != key
            || key.starts_with([';', '#'])
            || key.contains('=')
            || key.chars().any(char::is_control)
            || value.is_some_and(|v| v.chars().any(char::is_control))
            || (key.starts_with('[') && value.is_some_and(|v| v.trim_end().ends_with(']')))
        {
            return Err(invalid("invalid settings key or value"));
        }
    }
    let _transaction = transaction(dir)?;
    let pure_delete = edits.iter().all(|(_, _, value)| value.is_none());
    let original = match read_settings(&path) {
        Ok(text) => text,
        // Nothing to delete from a missing or damaged file, and a pure
        // deletion must not clear the damaged file the user still has.
        Err(e)
            if pure_delete
                && matches!(
                    e.kind(),
                    std::io::ErrorKind::NotFound | std::io::ErrorKind::InvalidData
                ) =>
        {
            return Ok(());
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) if e.kind() == std::io::ErrorKind::InvalidData => match text_to_change(dir) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(e) => return Err(e),
        },
        Err(e) => return Err(e),
    };
    if parse_ini(&original).iter().any(|(name, pairs)| {
        name == "general"
            && pairs
                .iter()
                .any(|(key, value)| key == "format" && loaded_format(Some(value)) > FORMAT)
    }) {
        return Err(invalid("settings format is newer than this build"));
    }
    let mut text = original.clone();
    for &(section, key, value) in edits {
        text = match value {
            Some(v) => set_ini_key(&text, section, key, v),
            None => remove_ini_key(&text, section, key),
        };
    }
    if text == original {
        return Ok(());
    }
    write_atomic(&path, text)
}

/// Changes only the two font fields in an existing named theme. The
/// resolved theme (not the system alias) is the authority, and user-edited
/// color/extra fields, comments and sparse inheritance remain untouched.
pub fn edit_theme_font(
    dir: &Path,
    previous: &Theme,
    font: &str,
    size: i32,
) -> Result<(), SettingsError> {
    let name = &previous.name;
    let path = theme_path(dir, name);
    let invalid = |reason| {
        SettingsError::new(
            &path,
            std::io::Error::new(std::io::ErrorKind::InvalidData, reason),
        )
    };
    if !matches!(
        Path::new(name).components().collect::<Vec<_>>().as_slice(),
        [std::path::Component::Normal(_)]
    ) || name.contains(['/', '\\', ':'])
        || font.trim().is_empty()
        || font.contains(['\r', '\n'])
        || !(6..=72).contains(&size)
    {
        return Err(invalid("invalid theme font"));
    }
    let _transaction = transaction(dir)?;
    // A mac-light/mac-dark alias with no file of its own lands in the aliased
    // light/dark file; an edited mac-*.ini present on disk is the authority.
    let alias = match name.to_ascii_lowercase().as_str() {
        "mac-light" => Some("light"),
        "mac-dark" => Some("dark"),
        _ => None,
    };
    let (name, path, text) = match std::fs::read_to_string(&path) {
        Ok(t) => (name.as_str(), path.clone(), t),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound && alias.is_some() => {
            let target = alias.unwrap_or_default();
            let target_path = theme_path(dir, target);
            let text = match std::fs::read_to_string(&target_path) {
                Ok(t) => t,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    let mut base = previous.clone();
                    base.name = target.into();
                    base.to_ini()
                }
                Err(e) => return Err(SettingsError::new(&target_path, e)),
            };
            (target, target_path, text)
        }
        Err(e)
            if e.kind() == std::io::ErrorKind::NotFound
                && matches!(name.as_str(), "light" | "dark") =>
        {
            (name.as_str(), path.clone(), previous.to_ini())
        }
        Err(e) => return Err(SettingsError::new(&path, e)),
    };
    let invalid = |reason| {
        SettingsError::new(
            &path,
            std::io::Error::new(std::io::ErrorKind::InvalidData, reason),
        )
    };
    if !parse_ini(&text).iter().any(|(section, _)| section == "theme") {
        return Err(invalid("theme file is invalid"));
    }
    let current = Theme::from_ini(name, &text);
    if current.format > FORMAT
        || current.font != previous.font
        || current.font_size != previous.font_size
    {
        return Err(invalid("theme changed or has a newer format"));
    }
    if current.font == font && current.font_size == size {
        return Ok(());
    }
    let edited = set_ini_key(&text, "theme", "font", font);
    let edited = set_ini_key(&edited, "theme", "font_size", &size.to_string());
    if edited == text {
        return Ok(());
    }
    // The themes directory may not exist yet on a first font edit.
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| SettingsError::new(&path, e))?;
    }
    write_atomic(&path, edited)
}

impl Settings {
    /// Before anything reads or writes settings.ini: a damaged one (`is_damaged`), which loads as the defaults, is left
    /// as it is and copied to `settings.ini.bad`, which no save touches. True when that copy was made now (once per
    /// content), so the caller says so once.
    pub fn keep_damaged(dir: &Path) -> bool {
        let Ok(_transaction) = transaction(dir) else {
            return false;
        };
        let Ok(bytes) = std::fs::read(dir.join("settings.ini")) else {
            return false;
        };
        let bad = dir.join("settings.ini.bad");
        is_damaged(&bytes)
            && !std::fs::read(&bad).is_ok_and(|b| b == bytes)
            && write_atomic(&bad, &bytes).is_ok()
    }

    pub fn load() -> Settings {
        Settings::load_from(&dir())
    }

    /// Missing or unreadable files yield defaults; builtin themes are always present and
    /// replaced by same-named theme files.
    pub fn load_from(dir: &Path) -> Settings {
        let mut s =
            Settings::from_ini(&read_settings(&dir.join("settings.ini")).unwrap_or_default());
        let mut files: Vec<PathBuf> = std::fs::read_dir(dir.join("themes"))
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|x| x.eq_ignore_ascii_case("ini")))
            .collect();
        files.sort();
        for p in files {
            let (Some(name), Ok(text)) = (
                p.file_stem().and_then(|n| n.to_str()),
                std::fs::read_to_string(&p),
            ) else {
                continue;
            };
            let t = Theme::from_ini(name, &text);
            match s.themes.iter_mut().find(|x| x.name == name) {
                Some(slot) => *slot = t,
                None => s.themes.push(t),
            }
        }
        s
    }

    /// settings.ini's text, with the built-in themes. `[keys]` is kept whole, so unknown `cmd.*` keys survive.
    fn from_ini(text: &str) -> Settings {
        let mut s = Settings::default();
        let sections = parse_ini(text);
        let profiles: Vec<Profile> = sections
            .iter()
            .filter_map(|(n, k)| {
                n.strip_prefix("profile ").map(|name| Profile::from_section(name.trim(), k))
            })
            .collect();
        if !profiles.is_empty() {
            s.profiles = profiles;
        }
        let general: Vec<&(String, String)> =
            sections.iter().filter(|(n, _)| n == "general").flat_map(|(_, k)| k).collect();
        let get = |key: &str| general.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str());
        s.active = get("profile").map_or_else(|| s.profiles[0].name.clone(), str::to_string);
        if let Some(v) = get("language") {
            s.language = v.to_string();
        }
        s.format = loaded_format(get("format"));
        s.keys = sections
            .iter()
            .filter(|(n, _)| n == "keys")
            .flat_map(|(_, k)| k.clone())
            .collect();

        let unknown: Vec<(String, String)> = general
            .iter()
            .filter(|(k, _)| !matches!(k.as_str(), "profile" | "language" | "format"))
            .map(|&kv| kv.clone())
            .collect();
        if !unknown.is_empty() {
            s.extra.push(("general".into(), unknown));
        }
        s.extra.extend(
            sections
                .iter()
                .filter(|(n, _)| {
                    !matches!(n.as_str(), "general" | "keys") && !n.starts_with("profile ")
                })
                .cloned(),
        );
        s
    }

    pub fn save(&self) {
        let _ = self.save_to(&dir());
    }

    /// Explicit whole-model replacement, not an edit of a loaded snapshot.
    /// Interactive writers use edit_keys/edit_theme_font instead. A file
    /// from a newer format is left as it is.
    pub fn save_to(&self, dir: &Path) -> Result<(), SettingsError> {
        let _transaction = transaction(dir)?;
        let themes = dir.join("themes");
        std::fs::create_dir_all(&themes).map_err(|e| SettingsError::new(&themes, e))?;
        let p = dir.join("settings.ini");
        if self.format <= FORMAT {
            match text_to_change(dir) {
                Ok(text) if Settings::from_ini(&text).format > FORMAT => {
                    return Err(SettingsError::invalid_data(
                        &p,
                        "settings format is newer than this build",
                    ));
                }
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e),
                _ => write_atomic(&p, self.settings_text())?,
            }
        }
        for t in self.themes.iter().filter(|t| t.format <= FORMAT) {
            write_atomic(&theme_path(dir, &t.name), t.to_ini())?;
        }
        Ok(())
    }

    fn settings_text(&self) -> String {
        let mut general = vec![
            ("format".to_string(), self.format.to_string()),
            ("profile".to_string(), self.active.clone()),
            ("language".to_string(), self.language.clone()),
        ];
        general
            .extend(self.extra.iter().filter(|(n, _)| n == "general").flat_map(|(_, k)| k.clone()));
        let mut sections = vec![("general".to_string(), general)];
        sections.extend(self.profiles.iter().map(Profile::to_section));
        if !self.keys.is_empty() {
            sections.push(("keys".to_string(), self.keys.clone()));
        }
        sections.extend(self.extra.iter().filter(|(n, _)| n != "general").cloned());
        write_ini(&sections)
    }

    /// The active profile, or the first one if the name is unknown.
    pub fn active_profile(&self) -> &Profile {
        self.profiles
            .iter()
            .find(|p| p.name == self.active)
            .unwrap_or(&self.profiles[0])
    }

    /// Falls back to "dark", then to the first theme.
    pub fn theme(&self, name: &str) -> &Theme {
        let find = |n: &str| self.themes.iter().find(|t| t.name.eq_ignore_ascii_case(n));
        // mac-light/mac-dark are aliases of the defaults now; a user's own file under either
        // name is loaded into `themes` and wins over the alias.
        let alias = match name.to_ascii_lowercase().as_str() {
            "mac-light" => Some("light"),
            "mac-dark" => Some("dark"),
            _ => None,
        };
        find(name)
            .or_else(|| alias.and_then(find))
            .or_else(|| find("dark"))
            .unwrap_or(&self.themes[0])
    }

    /// Writes the default files only where missing, so the user can edit them. A built-in theme file still
    /// holding an earlier version's unedited defaults gets the current defaults. settings.ini and theme files from
    /// before formats (0.1.x) are migrated in place: they get `format=` and keep everything else.
    pub fn ensure_files(dir: &Path) {
        let Ok(_transaction) = transaction(dir) else {
            return;
        };
        let d = Settings::default();
        let _ = std::fs::create_dir_all(dir.join("themes"));
        let write_new = |p: PathBuf, text: String| {
            let _ = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(p)
                .and_then(|mut f| std::io::Write::write_all(&mut f, text.as_bytes()));
        };
        write_new(dir.join("settings.ini"), d.settings_text());
        // Only the folder: a copy of a built-in language here would shadow the text of every later version.
        let _ = std::fs::create_dir_all(dir.join("lang"));
        for t in &d.themes {
            let p = theme_path(dir, &t.name);
            if matches!(t.name.as_str(), "light" | "dark")
                && std::fs::read_to_string(&p).is_ok_and(|text| {
                    Theme::is_legacy_default(&text)
                        || Theme::is_1_2_1_default(&text)
                        || Theme::is_1_4_default(&text)
                        || Theme::is_1_5_default(&text)
                })
            {
                let _ = write_atomic(&p, t.to_ini());
            }
            write_new(p, t.to_ini());
        }
        // The mac palettes are the light/dark defaults now and the mac-* names are aliases
        // that write no file: an unedited mac-*.ini left by 1.5.6-2 would shadow the alias
        // with its older values, so it goes. An edited one is the user's and stays.
        for name in ["mac-light", "mac-dark"] {
            let p = theme_path(dir, name);
            if !p.is_symlink()
                && std::fs::read_to_string(&p).is_ok_and(|text| Theme::is_stock_mac(&text))
            {
                let _ = std::fs::remove_file(&p);
            }
        }
        let themes = std::fs::read_dir(dir.join("themes"))
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path());
        for (p, section) in std::iter::once((dir.join("settings.ini"), "general")).chain(
            themes
                .filter(|p| p.extension().is_some_and(|x| x.eq_ignore_ascii_case("ini")))
                .map(|p| (p, "theme")),
        ) {
            let text = if section == "general" {
                read_settings(&p)
            } else {
                std::fs::read_to_string(&p).map_err(|e| SettingsError::new(&p, e))
            };
            if let Some(text) = text.ok().and_then(|t| stamp_format(&t, section)) {
                let _ = write_atomic(&p, text);
            }
        }
    }
}

#[cfg(test)]
#[path = "settings_tests.rs"]
mod tests;

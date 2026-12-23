//! Localization: one lookup (`tr` / `trf` / `trn`), English built in, Spanish, Arabic and Chinese shipped, `lang\<code>.ini`
//! overrides.
//! Pure Rust, no Win32.

use std::collections::HashMap;
use std::fmt::Display;
use std::path::Path;
use std::sync::OnceLock;

pub const EN: &str = include_str!("lang/en.ini");
pub const ES: &str = include_str!("lang/es.ini");
pub const AR: &str = include_str!("lang/ar.ini");
pub const ZH: &str = include_str!("lang/zh.ini");
pub const BUILTIN: [(&str, &str); 4] = [("en", EN), ("es", ES), ("ar", AR), ("zh", ZH)];
/// First segment of every key.
pub const AREAS: [&str; 25] = [
    "menu", "tb", "status", "group", "col", "home", "side", "fo", "conn", "pal", "preview", "tabs",
    "desk", "dlg", "err", "num", "cli", "inst", "reg", "usage", "dual", "sync", "compare", "title",
    "column",
];

pub struct Table {
    map: HashMap<String, String>,
    rtl: bool,
}

/// What a language file's `[meta]` section says with `direction=rtl` or `direction=ltr`; None when it says nothing.
fn direction(text: &str) -> Option<bool> {
    crate::settings::parse_ini(text)
        .into_iter()
        .filter(|(s, _)| s.eq_ignore_ascii_case("meta"))
        .flat_map(|(_, keys)| keys)
        .rfind(|(k, _)| k.eq_ignore_ascii_case("direction"))
        .map(|(_, v)| v.eq_ignore_ascii_case("rtl"))
}

fn unescape(v: &str) -> String {
    let mut out = String::with_capacity(v.len());
    let mut it = v.chars();
    while let Some(c) = it.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match it.next() {
            Some('n') => out.push('\n'),
            Some('\\') => out.push('\\'),
            Some(o) => {
                out.push('\\');
                out.push(o);
            }
            None => out.push('\\'),
        }
    }
    out
}

/// The seeded test's and fuzz/'s check: a language file of any text keeps every English key, and placeholder
/// substitution on it as a template does not panic.
#[cfg(any(test, fuzzing))]
pub fn fuzz_check(text: &str) {
    let t = Table::new(Some(text));
    assert!(
        Table::parse(EN).keys().all(|k| t.map.contains_key(k)),
        "{text:?}"
    );
    let mut junk = Table::new(None);
    junk.map.insert("k".into(), text.to_string());
    let _ = junk.fmt("k", &[("a", &1), ("b", &"x")]);
}

impl Table {
    /// All sections flattened, last duplicate wins.
    pub fn parse(text: &str) -> HashMap<String, String> {
        let mut m = HashMap::new();
        for (_, keys) in crate::settings::parse_ini(text) {
            for (k, v) in keys {
                m.insert(k, unescape(&v));
            }
        }
        m
    }

    /// English, then `lang` (ini text) over it.
    pub fn new(lang: Option<&str>) -> Table {
        let mut map = Table::parse(EN);
        if let Some(t) = lang {
            map.extend(Table::parse(t));
        }
        Table {
            map,
            rtl: lang.and_then(direction).unwrap_or(false),
        }
    }

    /// English, the built-in table for `code`, then the `<dir>\lang\*.ini` whose stem is `code` (any case, `_` or `-`)
    /// when it is UTF-8 and under 1 MiB. An emptied value in that file keeps the text under it.
    pub fn load(dir: &Path, code: &str) -> Table {
        let code = code.to_ascii_lowercase().replace('_', "-");
        let mut t = Table::new(BUILTIN.iter().find(|(c, _)| *c == code).map(|(_, s)| *s));
        if let Some(p) = lang_files(dir).find_map(|(c, p)| (c == code).then_some(p))
            && std::fs::metadata(&p).is_ok_and(|m| m.len() <= 1 << 20)
            && let Ok(text) = std::fs::read_to_string(&p)
        {
            t.map.extend(Table::parse(&text).into_iter().filter(|(_, v)| !v.is_empty()));
            t.rtl = direction(&text).unwrap_or(t.rtl);
        }
        t
    }

    /// The language is written right to left: its file's `[meta]` section says `direction=rtl`.
    pub fn rtl(&self) -> bool {
        self.rtl
    }

    pub fn get<'a>(&'a self, key: &'a str) -> &'a str {
        self.map.get(key).map_or(key, String::as_str)
    }

    /// One pass over the value, so an argument's own text (a file named `{error}`) is never substituted again.
    pub fn fmt(&self, key: &str, args: &[(&str, &dyn Display)]) -> String {
        let (mut out, mut rest) = (String::new(), self.get(key));
        while let Some(i) = rest.find('{') {
            out.push_str(&rest[..i]);
            rest = &rest[i..];
            match rest
                .find('}')
                .and_then(|j| args.iter().find(|(n, _)| *n == &rest[1..j]).map(|(_, v)| (j, v)))
            {
                Some((j, v)) => {
                    out.push_str(&v.to_string());
                    rest = &rest[j + 1..];
                }
                None => {
                    out.push('{');
                    rest = &rest[1..];
                }
            }
        }
        out + rest
    }

    pub fn plural(&self, base: &str, n: u64) -> String {
        let key = format!("{base}.{}", if n == 1 { "one" } else { "many" });
        self.fmt(&key, &[("n", &n)])
    }
}

/// The files of `<dir>\lang\*.ini` with their code: the stem in lowercase with `_` as `-` (`pt_BR.ini` is `pt-br`).
fn lang_files(dir: &Path) -> impl Iterator<Item = (String, std::path::PathBuf)> {
    std::fs::read_dir(dir.join("lang"))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let p = e.path();
            let code = p.file_stem()?.to_str()?.to_ascii_lowercase().replace('_', "-");
            p.extension()
                .is_some_and(|x| x.eq_ignore_ascii_case("ini"))
                .then_some((code, p))
        })
}

/// `en`, `es`, `ar`, `zh` and the codes of `<dir>\lang\*.ini`.
pub fn available(dir: &Path) -> Vec<String> {
    let mut v: Vec<String> = BUILTIN.iter().map(|(c, _)| c.to_string()).collect();
    for (s, _) in lang_files(dir) {
        if !v.contains(&s) {
            v.push(s);
        }
    }
    v
}

/// An explicit unknown setting gives English, never the system language.
pub fn resolve(setting: &str, system: &str, available: &[String]) -> String {
    let setting = setting.trim();
    let want = if setting.is_empty() || setting.eq_ignore_ascii_case("system") {
        system
    } else {
        setting
    }
    .to_ascii_lowercase();
    let want = want.replace('_', "-");
    let primary = want.split('-').next().unwrap_or("").to_string();
    [want, primary]
        .into_iter()
        .find(|c| available.contains(c))
        .unwrap_or_else(|| "en".into())
}

static ACTIVE: OnceLock<Table> = OnceLock::new();

/// Picks the language and freezes the table; a second call is ignored. Nothing may call `tr` before this.
pub fn init(dir: &Path, setting: &str, system: &str) -> String {
    let code = resolve(setting, system, &available(dir));
    let _ = ACTIVE.set(Table::load(dir, &code));
    code
}

fn active() -> &'static Table {
    ACTIVE.get_or_init(|| Table::new(None))
}

/// The active language is right to left: the app mirrors its windows (#39).
pub fn is_rtl() -> bool {
    active().rtl
}

pub fn tr(key: &'static str) -> &'static str {
    active().get(key)
}

pub fn trf(key: &'static str, args: &[(&str, &dyn Display)]) -> String {
    active().fmt(key, args)
}

pub fn trn(base: &'static str, n: u64) -> String {
    active().plural(base, n)
}

#[cfg(test)]
#[path = "i18n_tests.rs"]
mod tests;

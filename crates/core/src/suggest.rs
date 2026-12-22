//! The drop-down of suggestions under the address bar and the search box: which rows it shows, which one is
//! highlighted, and what each key does to it. The window is the app's `suggest_list`.
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER,
    CoCreateInstance,
    CoTaskMemFree,
    IEnumString,
};
use windows::Win32::UI::Shell::{CLSID_ACLHistory, CLSID_ACLMRU, CLSID_ACListISF, IACList};
use windows::core::{GUID, HSTRING, Interface, PWSTR};

/// A key pressed in the box while the list may be open.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Key {
    Up,
    Down,
    PageUp,
    PageDown,
    Enter,
    Tab,
    Escape,
}

/// Where a suggestion comes from, which decides what taking it does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Origin {
    /// An exact path, never read again as typed text: a name the shell listed in the typed folder, or a local place
    /// from the browsing history.
    Path,
    /// The browsing history or the typed-address list: text the user typed once, taken as typed again.
    Typed,
    /// A past search.
    Search,
}

/// One suggestion: its text and where it comes from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    pub text: String,
    pub origin: Origin,
}

impl AsRef<str> for Row {
    fn as_ref(&self) -> &str {
        &self.text
    }
}

/// What a key does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action<T = String> {
    /// Not the list's: the box and the window handle the key as they would with no list.
    Pass,
    /// Open the list over the box text (Down in an empty box).
    Open,
    /// The highlight moved; the key stops here.
    Moved,
    /// Close the list; the key stops here (the first Escape).
    Close,
    /// Take the highlighted row (Enter); with none highlighted the key goes on and the box reads its own text.
    Take(Option<T>),
    /// Put the highlighted row in the box and close the list; the key stops here and the box keeps the keyboard (Tab).
    Complete(T),
}

/// The rows shown, the highlighted one and the first one in view.
#[derive(Debug)]
pub struct List<T = String> {
    rows: Vec<T>,
    sel: Option<usize>,
    top: usize,
    /// How many rows the window shows at once.
    page: usize,
}

impl<T> Default for List<T> {
    fn default() -> Self {
        List {
            rows: Vec::new(),
            sel: None,
            top: 0,
            page: 0,
        }
    }
}

/// The suggestions in `all` that start with `typed`, ignoring case, in their order.
pub fn matching<T: AsRef<str> + Clone>(all: &[T], typed: &str) -> Vec<T> {
    let t = typed.to_lowercase();
    all.iter()
        .filter(|s| s.as_ref().to_lowercase().starts_with(&t))
        .cloned()
        .collect()
}

impl<T: Clone + PartialEq> List<T> {
    /// Shows `rows`, nothing highlighted, scrolled to the top; the window shows `page` of them at once.
    pub fn set(&mut self, rows: Vec<T>, page: usize) {
        *self = List {
            rows,
            sel: None,
            top: 0,
            page: page.max(1),
        };
    }

    /// Shows `rows` in place of the list's (newer ones for the same text), keeping the highlighted row where it is
    /// still offered: a list that fills in late never moves what the user picked.
    pub fn refill(&mut self, rows: Vec<T>, page: usize) {
        let kept = self.picked();
        self.set(rows, page);
        if let Some(i) = kept.and_then(|k| self.rows.iter().position(|r| *r == k)) {
            self.select(i);
        }
    }

    pub fn rows(&self) -> &[T] {
        &self.rows
    }

    pub fn selected(&self) -> Option<usize> {
        self.sel
    }

    /// The rows in view: from the first one shown, up to a page of them.
    pub fn visible(&self) -> std::ops::Range<usize> {
        self.top..(self.top + self.page).min(self.rows.len())
    }

    /// Highlights row `i` (the pointer is over it), scrolling it into view.
    pub fn select(&mut self, i: usize) {
        if i < self.rows.len() {
            self.sel = Some(i);
            if i < self.top {
                self.top = i;
            } else if i >= self.top + self.page {
                self.top = i + 1 - self.page;
            }
        }
    }

    /// Scrolls by `rows` (the wheel), keeping a full page in view; the highlight stays where it was.
    pub fn scroll(&mut self, rows: i32) {
        let last = self.rows.len().saturating_sub(self.page) as i64;
        self.top = (self.top as i64 + rows as i64).clamp(0, last) as usize;
    }

    /// Moves the highlight by `delta` rows, stopping at the ends. With nothing highlighted Down starts at the first
    /// row and Up at the last.
    fn step(&mut self, delta: i64) -> Action<T> {
        let Some(last) = self.rows.len().checked_sub(1).map(|l| l as i64) else {
            return Action::Moved;
        };
        let to = match self.sel {
            None if delta > 0 => (delta - 1).min(last),
            None => (last + delta + 1).max(0),
            Some(s) => (s as i64 + delta).clamp(0, last),
        };
        self.select(to as usize);
        Action::Moved
    }

    fn picked(&self) -> Option<T> {
        self.sel.and_then(|i| self.rows.get(i).cloned())
    }

    /// What `key` does with the list `open` or closed; `empty`: the box holds no text.
    pub fn key(&mut self, key: Key, open: bool, empty: bool) -> Action<T> {
        if !open {
            return if key == Key::Down && empty {
                Action::Open
            } else {
                Action::Pass
            };
        }
        let page = self.page as i64;
        match key {
            Key::Up => self.step(-1),
            Key::Down => self.step(1),
            Key::PageUp => self.step(-page),
            Key::PageDown => self.step(page),
            Key::Enter => Action::Take(self.picked()),
            Key::Tab => self.picked().map_or(Action::Pass, Action::Complete),
            Key::Escape => Action::Close,
        }
    }
}

/// The folder part of a typed address: up to and including its last `\` or `/`; empty when it has none.
pub fn folder_part(typed: &str) -> &str {
    typed.rfind(['\\', '/']).map_or("", |i| &typed[..=i])
}

/// Most rows one address suggestion list holds.
const MAX_ADDRESS: usize = 1000;
const TYPED_URLS: &str = r"Software\Microsoft\Internet Explorer\TypedURLs";
const TYPED_PATHS: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\TypedPaths";

/// What the address bar suggests for `typed`, from the shell's own lists that the system's drop-down read
/// (SHAutoComplete with SHACF_FILESYSTEM and SHACF_URLALL): the names in the typed folder, the browsing history and
/// the typed-address list. Sorted, no repeats, only those that start with `typed`. It lists a folder, so it may wait
/// on a slow drive: call it on a worker thread with COM initialized.
pub fn address(typed: &str) -> Vec<Row> {
    if typed.trim().is_empty() {
        return Vec::new();
    }
    let folder = HSTRING::from(folder_part(typed));
    let mut all = Vec::new();
    for (clsid, origin) in [
        (CLSID_ACListISF, Origin::Path),
        (CLSID_ACLHistory, Origin::Typed),
        (CLSID_ACLMRU, Origin::Typed),
    ] {
        all.extend(shell_list(&clsid, &folder).into_iter().map(|text| history_row(text, origin)));
    }
    // The addresses typed in a browser's and in Explorer's address bar, which the system's list offered too.
    for key in [TYPED_URLS, TYPED_PATHS] {
        let typed = (1..=50).map_while(|i| crate::packaged::reg_string(key, &format!("url{i}")));
        all.extend(typed.map(|text| Row {
            text,
            origin: Origin::Typed,
        }));
    }
    let mut rows = matching(&merge(all), typed);
    rows.truncate(MAX_ADDRESS);
    rows
}

/// A row of one of the shell's lists: a local place the history keeps as a `file:///C:/...` URL is offered as its
/// path (`C:\...`), as the system's list showed it, so typing the path finds it.
fn history_row(text: String, origin: Origin) -> Row {
    match text.strip_prefix("file:///").filter(|p| p.as_bytes().get(1) == Some(&b':')) {
        Some(p) => Row {
            text: unescape(p).replace('/', "\\"),
            origin: Origin::Path,
        },
        None => Row { text, origin },
    }
}

/// `%XX` escapes of a URL's path back to the bytes, read as UTF-8.
fn unescape(s: &str) -> String {
    let b = s.as_bytes();
    let (mut out, mut i) = (Vec::with_capacity(b.len()), 0);
    while i < b.len() {
        match (
            b[i],
            s.get(i + 1..i + 3).and_then(|h| u8::from_str_radix(h, 16).ok()),
        ) {
            (b'%', Some(x)) => {
                out.push(x);
                i += 3;
            }
            (c, _) => {
                out.push(c);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Sorted without regard to case and without repeats; of rows that differ only in case the folder's own name stays.
fn merge(mut all: Vec<Row>) -> Vec<Row> {
    all.sort_by(|a, b| {
        a.text
            .to_lowercase()
            .cmp(&b.text.to_lowercase())
            .then((a.origin != Origin::Path).cmp(&(b.origin != Origin::Path)))
    });
    all.dedup_by(|a, b| a.text.to_lowercase() == b.text.to_lowercase());
    all
}

/// Every string one of the shell's autocomplete lists gives, expanded to `folder` where it lists folders.
fn shell_list(clsid: &GUID, folder: &HSTRING) -> Vec<String> {
    let mut out = Vec::new();
    unsafe {
        let Ok(list) = CoCreateInstance::<_, IEnumString>(clsid, None, CLSCTX_INPROC_SERVER) else {
            return out;
        };
        // Expand after Reset: a Reset goes back to the list's own top level.
        if list.Reset().is_err() {
            return out;
        }
        if !folder.is_empty()
            && let Ok(ac) = list.cast::<IACList>()
        {
            let _ = ac.Expand(folder);
        }
        let mut one = [PWSTR::null()];
        let mut got = 0u32;
        // A folder of many thousands: rows past the cap are never shown, so they are not read either.
        while out.len() < 20 * MAX_ADDRESS
            && list.Next(&mut one, Some(&mut got)).is_ok()
            && got == 1
        {
            if let Ok(s) = one[0].to_string() {
                out.push(s);
            }
            CoTaskMemFree(Some(one[0].0 as *const _));
        }
    }
    out
}

#[cfg(test)]
#[path = "suggest_tests.rs"]
mod tests;

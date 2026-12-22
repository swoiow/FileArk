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
mod tests {
    use super::*;

    fn v(s: &[&str]) -> Vec<String> {
        s.iter().map(|s| s.to_string()).collect()
    }

    fn list(n: usize, page: usize) -> List {
        let mut l = List::default();
        l.set((0..n).map(|i| format!("r{i}")).collect(), page);
        l
    }

    #[test]
    fn matching_keeps_order_and_ignores_case() {
        let all = v(&["zeta", "Alpha", "alpine", "beta"]);
        assert_eq!(
            matching(&all, ""),
            all,
            "an empty box offers everything, in the given order"
        );
        assert_eq!(matching(&all, "AL"), v(&["Alpha", "alpine"]));
        assert_eq!(
            matching(&all, "alpha"),
            v(&["Alpha"]),
            "the typed text itself stays, as in the system's list"
        );
        assert_eq!(matching(&all, "q"), Vec::<String>::new());
        assert_eq!(
            matching(&v(&["\u{c4}1", "\u{e4}2"]), "\u{e4}"),
            v(&["\u{c4}1", "\u{e4}2"])
        );
    }

    #[test]
    fn a_closed_list_opens_only_on_down_in_an_empty_box() {
        let mut l = list(3, 10);
        assert_eq!(l.key(Key::Down, false, true), Action::Open);
        assert_eq!(l.key(Key::Down, false, false), Action::Pass);
        for k in [Key::Up, Key::Enter, Key::Tab, Key::Escape, Key::PageDown] {
            assert_eq!(
                l.key(k, false, true),
                Action::Pass,
                "{k:?} is the box's while the list is closed"
            );
        }
    }

    #[test]
    fn arrows_and_pages_move_and_stop_at_the_ends() {
        let mut l = list(10, 4);
        assert_eq!(l.key(Key::Down, true, false), Action::Moved);
        assert_eq!(l.selected(), Some(0));
        l.key(Key::Up, true, false);
        assert_eq!(l.selected(), Some(0), "stops at the first row");
        l.key(Key::PageDown, true, false);
        assert_eq!(
            (l.selected(), l.visible()),
            (Some(4), 1..5),
            "the highlight stays in view"
        );
        l.key(Key::PageDown, true, false);
        l.key(Key::PageDown, true, false);
        assert_eq!((l.selected(), l.visible()), (Some(9), 6..10));
        l.key(Key::PageUp, true, false);
        assert_eq!((l.selected(), l.visible()), (Some(5), 5..9));
        let mut l = list(10, 4);
        l.key(Key::Up, true, false);
        assert_eq!(
            l.selected(),
            Some(9),
            "Up from nothing starts at the last row"
        );
        let mut empty = list(0, 4);
        assert_eq!(empty.key(Key::Down, true, false), Action::Moved);
        assert_eq!(empty.selected(), None);
    }

    #[test]
    fn enter_tab_and_escape() {
        let mut l = list(3, 10);
        assert_eq!(
            l.key(Key::Enter, true, false),
            Action::Take(None),
            "Enter with nothing highlighted goes on as typed"
        );
        assert_eq!(
            l.key(Key::Tab, true, false),
            Action::Pass,
            "Tab with nothing highlighted moves on"
        );
        assert_eq!(l.key(Key::Escape, true, false), Action::Close);
        l.key(Key::Down, true, false);
        l.key(Key::Down, true, false);
        assert_eq!(
            l.key(Key::Enter, true, false),
            Action::Take(Some("r1".into()))
        );
        assert_eq!(l.key(Key::Tab, true, false), Action::Complete("r1".into()));
    }

    #[test]
    fn rows_that_fill_in_late_keep_the_highlight() {
        let mut l = List::default();
        l.set(v(&["a1", "a2"]), 4);
        l.key(Key::Down, true, false);
        l.key(Key::Down, true, false);
        l.refill(v(&["a0", "a1", "a2", "a3"]), 4);
        assert_eq!(
            l.key(Key::Enter, true, false),
            Action::Take(Some("a2".into())),
            "the row picked stays picked"
        );
        l.refill(v(&["b1"]), 4);
        assert_eq!(
            l.selected(),
            None,
            "gone from the rows: nothing highlighted"
        );
    }

    #[test]
    fn the_wheel_scrolls_within_the_rows() {
        let mut l = list(10, 4);
        l.scroll(3);
        assert_eq!(l.visible(), 3..7);
        l.scroll(30);
        assert_eq!(l.visible(), 6..10);
        l.scroll(-99);
        assert_eq!(l.visible(), 0..4);
        let mut short = list(2, 4);
        short.scroll(5);
        assert_eq!(short.visible(), 0..2);
        l.select(8);
        assert_eq!(
            l.visible(),
            5..9,
            "a row the pointer reaches comes into view"
        );
    }

    #[test]
    fn a_local_place_from_the_history_is_offered_as_its_path() {
        let row = |t: &str| history_row(t.into(), Origin::Typed);
        assert_eq!(
            row("file:///C:/Users/x%20y/Doc%C3%BAs"),
            Row {
                text: r"C:\Users\x y\Docús".into(),
                origin: Origin::Path
            }
        );
        assert_eq!(
            row("file:///D:/a%2"),
            Row {
                text: r"D:\a%2".into(),
                origin: Origin::Path
            },
            "a % that escapes nothing stays"
        );
        assert_eq!(
            row("https://example.com/a"),
            Row {
                text: "https://example.com/a".into(),
                origin: Origin::Typed
            }
        );
        assert_eq!(
            row("file://server/share/a"),
            Row {
                text: "file://server/share/a".into(),
                origin: Origin::Typed
            }
        );
        assert_eq!(
            matching(&[row("file:///C:/Users")], "C:").len(),
            1,
            "typing the drive finds it"
        );
    }

    #[test]
    fn the_address_offers_the_historys_local_places_under_their_paths() {
        // On this machine's own history: every `file:///C:` place it holds comes back as a `C:\` row.
        let (got, places) = std::thread::spawn(|| {
            let _com = crate::com::ComInit::sta();
            let places = shell_list(&CLSID_ACLHistory, &HSTRING::new())
                .iter()
                .filter(|s| s.to_lowercase().starts_with("file:///c:"))
                .count();
            (address("C:"), places)
        })
        .join()
        .unwrap();
        let paths = got
            .iter()
            .filter(|r| r.origin == Origin::Path && r.text.to_lowercase().starts_with(r"c:\"))
            .count();
        assert!(
            paths >= places.min(MAX_ADDRESS - 50),
            "{paths} rows for {places} places: {got:?}"
        );
    }

    #[test]
    fn the_address_offers_what_was_typed_in_explorers_address_bar() {
        // On this machine's own list; a machine without one proves nothing and passes.
        let Some(first) = crate::packaged::reg_string(TYPED_PATHS, "url1") else {
            return;
        };
        let got = std::thread::spawn(move || {
            let _com = crate::com::ComInit::sta();
            (address(&first), first)
        })
        .join()
        .unwrap();
        assert!(
            got.0.iter().any(|r| r.text.eq_ignore_ascii_case(&got.1)),
            "{:?} is not among {:?}",
            got.1,
            got.0
        );
    }

    #[test]
    fn of_rows_that_differ_only_in_case_the_folders_own_name_stays() {
        let row = |text: &str, origin| Row {
            text: text.into(),
            origin,
        };
        let got = merge(vec![
            row(r"C:\b", Origin::Typed),
            row(r"c:\A", Origin::Typed),
            row(r"C:\a", Origin::Path),
            row(r"C:\B", Origin::Path),
        ]);
        assert_eq!(
            got,
            [row(r"C:\a", Origin::Path), row(r"C:\B", Origin::Path)]
        );
    }

    #[test]
    fn the_folder_of_a_typed_address() {
        assert_eq!(folder_part(r"C:\Win"), r"C:\");
        assert_eq!(folder_part(r"C:\Windows\"), r"C:\Windows\");
        assert_eq!(folder_part(r"\\server\share\do"), r"\\server\share\");
        assert_eq!(folder_part("C:/x/y"), "C:/x/");
        assert_eq!(folder_part("Doc"), "");
    }

    #[test]
    fn the_address_lists_the_typed_folder_on_a_worker() {
        let dir = std::env::temp_dir().join(format!("rexplorer-suggest-{}", std::process::id()));
        for d in ["inner", "index", "other"] {
            std::fs::create_dir_all(dir.join(d)).unwrap();
        }
        std::fs::write(dir.join("info.txt"), "x").unwrap();
        let base = dir.to_string_lossy().into_owned();
        let typed = format!(r"{base}\IN");
        // As the app calls it: on a thread of its own.
        let got = std::thread::spawn(move || {
            let _com = crate::com::ComInit::sta();
            address(&typed)
        })
        .join()
        .unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        let names: Vec<_> = got
            .iter()
            .map(|s| s.text.rsplit('\\').next().unwrap_or_default().to_string())
            .collect();
        assert_eq!(names, ["index", "info.txt", "inner"], "{got:?}");
        assert!(
            got.iter().all(|s| s.text.to_lowercase().starts_with(&base.to_lowercase())
                && s.origin == Origin::Path),
            "{got:?}"
        );
        assert!(address("  ").is_empty());
    }
}

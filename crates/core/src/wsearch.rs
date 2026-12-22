//! The Windows Search index (the WSearch service): which folders it covers, and a file name query below a folder.
//! Call it on a worker thread initialized with `ComInit::mta()`. Every failure (service stopped or disabled, no
//! catalog) is an `Err` the caller falls back from.
use std::sync::atomic::{AtomicBool, Ordering};

use windows::Win32::Foundation::E_FAIL;
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CLSCTX_LOCAL_SERVER, CoCreateInstance};
use windows::Win32::System::Search::{
    CSearchManager,
    DBACCESSOR_ROWDATA,
    DBBINDING,
    DBMEMOWNER_CLIENTOWNED,
    DBPARAMIO_NOTPARAM,
    DBPART_LENGTH,
    DBPART_STATUS,
    DBPART_VALUE,
    DBSTATUS_S_OK,
    DBTYPE_WSTR,
    HACCESSOR,
    IAccessor,
    ICommand,
    ICommandText,
    IDBCreateCommand,
    IDBCreateSession,
    IDBInitialize,
    IDataInitialize,
    IRowset,
    ISearchCrawlScopeManager,
    ISearchManager,
    MSDAINITIALIZE,
};
use windows::core::{Error, GUID, HSTRING, IUnknown, Interface, Result, w};

use crate::com::take_cotaskmem_string;
use crate::query::{Query, Term, Test, glob, has_wildcard};

/// The OLE DB command dialect "provider default" (oledb.h); the windows crate does not carry it.
const DBGUID_DEFAULT: GUID = GUID::from_u128(0xc8b521fb_5cf3_11ce_ade5_00aa0044773d);
/// Longest path a row carries, in UTF-16 units; a longer one comes back truncated and is skipped.
const PATH_MAX: usize = 32768;

/// The two questions a search asks the index: names first (fast), then names or contents.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Pass {
    Names,
    Contents,
}

pub struct Index {
    scope: ISearchCrawlScopeManager,
    connection: String,
}

#[repr(C)]
struct Row {
    status: u32,
    len: usize,
    value: [u16; PATH_MAX],
}

impl Index {
    pub fn open() -> Result<Index> {
        unsafe {
            let manager: ISearchManager =
                CoCreateInstance(&CSearchManager, None, CLSCTX_LOCAL_SERVER)?;
            let catalog = manager.GetCatalog(w!("SystemIndex"))?;
            let connection = take_cotaskmem_string(catalog.GetQueryHelper()?.ConnectionString()?);
            Ok(Index {
                scope: catalog.GetCrawlScopeManager()?,
                connection,
            })
        }
    }

    /// Whether the index covers folder `path` (a file system path), by the crawl scope rules.
    pub fn covers(&self, path: &str) -> bool {
        unsafe { self.scope.IncludedInCrawlScope(&HSTRING::from(folder_url(path))) }
            .is_ok_and(|b| b.as_bool())
    }

    /// Folders strictly below `root` the index leaves out, named by its exclusion rules (AppData in a user profile):
    /// the caller walks them. A folder inside another one listed is left to that one's walk.
    pub fn excluded_below(&self, root: &str) -> Result<Vec<String>> {
        let mut patterns = Vec::new();
        unsafe {
            let rules = self.scope.EnumerateScopeRules()?;
            loop {
                let (mut rule, mut got) = ([None], 0);
                rules.Next(&mut rule, &mut got)?;
                let Some(rule) = rule[0].take().filter(|_| got == 1) else {
                    break;
                };
                if !rule.IsIncluded()?.as_bool() {
                    patterns.push(take_cotaskmem_string(rule.PatternOrURL()?));
                }
            }
        }
        let subfolders = |dir: &str| -> Vec<String> {
            let Ok(entries) = std::fs::read_dir(format!("{dir}\\")) else {
                return Vec::new();
            };
            entries
                .flatten()
                .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .collect()
        };
        // A rule can be overridden by another one: only what the index really leaves out counts.
        let dirs = patterns
            .iter()
            .flat_map(|p| expand(p, root, &subfolders))
            .filter(|d| std::path::Path::new(d).is_dir() && !self.covers(d));
        Ok(outermost(dirs.collect()))
    }

    /// Paths below folder `root` that answer `query` in `pass` (what SQL can say goes to the index; the rest is
    /// checked on each row), in batches. `cancel` is checked before every row.
    pub fn query(
        &self,
        root: &str,
        query: &Query,
        pass: Pass,
        cancel: &AtomicBool,
        sink: &mut dyn FnMut(Vec<String>),
    ) -> Result<()> {
        let (conditions, rest) = split(query, pass);
        unsafe {
            let init: IDataInitialize =
                CoCreateInstance(&MSDAINITIALIZE, None, CLSCTX_INPROC_SERVER)?;
            let mut source: Option<IUnknown> = None;
            init.GetDataSource(
                None,
                CLSCTX_INPROC_SERVER.0,
                &HSTRING::from(&self.connection),
                &IDBInitialize::IID,
                &mut source,
            )?;
            let source: IDBInitialize = source.ok_or(E_FAIL)?.cast()?;
            source.Initialize()?;
            let session: IDBCreateCommand = source
                .cast::<IDBCreateSession>()?
                .CreateSession(None, &IDBCreateCommand::IID)?
                .cast()?;
            let text: ICommandText = session.CreateCommand(None, &ICommandText::IID)?.cast()?;
            text.SetCommandText(&DBGUID_DEFAULT, &HSTRING::from(sql(root, &conditions)))?;
            let mut rowset: Option<IUnknown> = None;
            text.cast::<ICommand>()?
                .Execute(None, &IRowset::IID, None, None, Some(&mut rowset))?;
            let rowset: IRowset = rowset.ok_or(E_FAIL)?.cast()?;
            let accessor: IAccessor = rowset.cast()?;
            let binding = DBBINDING {
                iOrdinal: 1,
                obValue: std::mem::offset_of!(Row, value),
                obLength: std::mem::offset_of!(Row, len),
                obStatus: std::mem::offset_of!(Row, status),
                dwPart: (DBPART_VALUE.0 | DBPART_LENGTH.0 | DBPART_STATUS.0) as u32,
                dwMemOwner: DBMEMOWNER_CLIENTOWNED.0 as u32,
                eParamIO: DBPARAMIO_NOTPARAM.0 as u32,
                cbMaxLen: PATH_MAX * 2,
                wType: DBTYPE_WSTR.0 as u16,
                ..Default::default()
            };
            let mut handle = HACCESSOR::default();
            accessor.CreateAccessor(
                DBACCESSOR_ROWDATA.0 as u32,
                1,
                &binding,
                size_of::<Row>(),
                &mut handle,
                None,
            )?;
            let mut row = Box::new(Row {
                status: 0,
                len: 0,
                value: [0; PATH_MAX],
            });
            let mut batch = Vec::new();
            let mut result = Ok(());
            let (mut strays, mut inside) = (0usize, 0usize);
            while !cancel.load(Ordering::Relaxed) {
                let (mut hrow, mut got) = (0usize, 0usize);
                // The binding passes this slice's length as the row count and its first element as the HROW array.
                if let Err(e) = rowset.GetNextRows(0, 0, &mut got, &mut [&mut hrow as *mut usize]) {
                    result = Err(e);
                    break;
                }
                if got == 0 {
                    break;
                }
                let read = rowset.GetData(hrow, handle, &mut *row as *mut Row as *mut _);
                let _ = rowset.ReleaseRows(
                    1,
                    &hrow,
                    std::ptr::null(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                );
                if read.is_ok() && row.status == DBSTATUS_S_OK.0 as u32 {
                    let url = String::from_utf16_lossy(&row.value[..(row.len / 2).min(PATH_MAX)]);
                    match url_path(&url)
                        .and_then(|path| classify(root, &path, &rest).map(|hit| (path, hit)))
                    {
                        None => strays += 1,
                        Some((path, true)) => {
                            inside += 1;
                            batch.push(path);
                        }
                        Some((_, false)) => inside += 1,
                    }
                }
                if batch.len() >= 256 {
                    sink(std::mem::take(&mut batch));
                }
            }
            let _ = accessor.ReleaseAccessor(handle, None);
            if !batch.is_empty() {
                sink(batch);
            }
            // A row outside the root (no URL, or SCOPE's own rules) is left out; when every row is one, the index does
            // not answer for this folder and the caller walks it.
            if result.is_ok() && strays > 0 && inside == 0 {
                return Err(Error::new(
                    E_FAIL,
                    format!("{strays} index rows, none below {root}"),
                ));
            }
            result
        }
    }
}

/// The file system path of an index row's `System.ItemUrl`: `file:C:/a b/x#1%.txt` is `C:\a b\x#1%.txt` (the URL is
/// not escaped), `file://server/share/x` is `\\server\share\x`. None for any other URL. `System.ItemPathDisplay` is
/// not the path: it names a moved known folder by its old place (`Documents` for files in `Documentos`).
fn url_path(url: &str) -> Option<String> {
    let path = url
        .get(..5)
        .filter(|s| s.eq_ignore_ascii_case("file:"))
        .and_then(|_| url.get(5..))?
        .replace('/', "\\");
    let bare = path.trim_start_matches('\\');
    let drive = bare
        .as_bytes()
        .get(..2)
        .is_some_and(|d| d[0].is_ascii_alphabetic() && d[1] == b':');
    let unc =
        path.len() - bare.len() == 2 && bare.split('\\').filter(|s| !s.is_empty()).count() >= 2;
    if drive {
        Some(bare.to_string())
    } else if unc {
        Some(path)
    } else {
        None
    }
}

/// Crawl scope rules name folders with a trailing separator (`file:///C:\Users\*`); without it an excluded folder's
/// own URL would not match its rule.
fn folder_url(path: &str) -> String {
    format!("file:///{}\\", path.trim_end_matches('\\'))
}

/// A string literal of the index's SQL: quotes doubled. With `like`, the LIKE wildcards `%`, `_` and `[` match
/// themselves (bracketed).
fn literal(text: &str, like: bool) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    for c in text.chars() {
        match c {
            '\'' => out.push_str("''"),
            '%' | '_' | '[' if like => {
                out.push('[');
                out.push(c);
                out.push(']');
            }
            c => out.push(c),
        }
    }
    out
}

/// Whether the names pass says anything: a `content:` term is for the contents pass, which asks names too.
pub fn names_pass_useful(query: &Query) -> bool {
    !query.has_content()
}

/// Whether the contents pass has something to ask: a `content:` term, or a plain word it makes sense to look up.
pub fn contents_pass_useful(query: &Query) -> bool {
    query.has_content()
        || query
            .groups
            .iter()
            .flatten()
            .any(|t| !t.not && matches!(&t.test, Test::Word(w) if worth(w)))
}

/// Whether a plain word is looked up in contents: no wildcard, and two letters or digits (or one that is not ASCII);
/// a word of only punctuation is an error for the index.
fn worth(word: &str) -> bool {
    !has_wildcard(word)
        && (word.chars().filter(|c| c.is_alphanumeric()).count() >= 2
            || word.chars().any(|c| !c.is_ascii() && c.is_alphanumeric()))
}

/// A LIKE pattern for a name test: the text anywhere in the name, or with a wildcard the whole name.
fn like(text: &str) -> String {
    let text = literal(text, true);
    if has_wildcard(&text) {
        text.replace('*', "%").replace('?', "_")
    } else {
        format!("%{text}%")
    }
}

/// A contents test: the text as a phrase whose last word may be longer.
fn contains(text: &str) -> String {
    format!(
        "CONTAINS(System.Search.Contents, '\"{}*\"')",
        literal(&text.replace('"', " "), false)
    )
}

/// A term as SQL, or None when SQL cannot say it (kinds, dates, sizes, extensions, or contents in the names pass).
fn term_sql(term: &Term, pass: Pass) -> Option<String> {
    let name = |w: &str| format!("System.FileName LIKE '{}'", like(w));
    Some(match (&term.test, term.not, pass) {
        (Test::Word(w) | Test::Name(w), true, _) => format!("NOT {}", name(w)),
        (Test::Name(w), false, _) => name(w),
        (Test::Word(w), false, Pass::Contents) if worth(w) => {
            format!("({} OR {})", name(w), contains(w))
        }
        (Test::Word(w), false, _) => name(w),
        (Test::Content(c), false, Pass::Contents) => contains(c),
        (Test::Content(c), true, Pass::Contents) => format!("NOT {}", contains(c)),
        _ => return None,
    })
}

/// What SQL says of `query` in `pass`: one condition per group it can say whole, and the groups it cannot, as a query
/// for the rows to be checked against. The rows of the conditions are trusted: their names are not checked again.
fn split(query: &Query, pass: Pass) -> (Vec<String>, Query) {
    let (mut conditions, mut rest) = (Vec::new(), Vec::new());
    for group in &query.groups {
        let parts: Option<Vec<String>> = group.iter().map(|t| term_sql(t, pass)).collect();
        match parts.as_deref() {
            Some([one]) => conditions.push(one.clone()),
            Some(many) => conditions.push(format!("({})", many.join(" OR "))),
            None => rest.push(group.clone()),
        }
    }
    // A `tag:` group stays in the rest, with the tags it looks in.
    (conditions, query.with_groups(rest))
}

/// The query: items below `root` that answer every condition (all items without: the rest of the query is checked on
/// each row). User text only ever goes in as an escaped literal.
fn sql(root: &str, conditions: &[String]) -> String {
    let mut scope = root.trim_end_matches('\\').to_string();
    if scope.ends_with(':') {
        scope.push('\\');
    }
    let mut sql = format!(
        "SELECT System.ItemUrl FROM SystemIndex WHERE SCOPE='file:{}'",
        literal(&scope, false)
    );
    for c in conditions {
        sql.push_str(" AND ");
        sql.push_str(c);
    }
    sql
}

/// An index row for a search of `root`: whether it answers `rest`, the groups the SQL did not say (the filters, as the
/// walk would), or None when it is not strictly below `root` (the index's SCOPE has its own rules). The names the SQL
/// matched are not looked at again: a contents hit has no word in its name.
fn classify(root: &str, path: &str, rest: &Query) -> Option<bool> {
    below(path, root).then(|| rest.path_matches(std::path::Path::new(path)))
}

/// Whether `path` is strictly below folder `root`, ignoring case.
fn below(path: &str, root: &str) -> bool {
    path.to_lowercase()
        .starts_with(&format!("{}\\", root.trim_end_matches('\\').to_lowercase()))
}

/// Folders strictly below `root` that rule `pattern` (`file:///C:\Users\*\AppData\*`) names, listing folders with
/// `subfolders` only where the pattern has a `*`.
/// shortcut: `*` matches within one folder name here, the rules let it span several; such a rule names fewer folders,
/// so their files stay missing. Upgrade to walking the rule's whole literal prefix if a real rule needs it.
fn expand(pattern: &str, root: &str, subfolders: &dyn Fn(&str) -> Vec<String>) -> Vec<String> {
    let Some(path) = pattern
        .get(..8)
        .filter(|s| s.eq_ignore_ascii_case("file:///"))
        .and_then(|_| pattern.get(8..))
    else {
        return Vec::new();
    };
    let mut segments = path.trim_end_matches('*').split('\\').filter(|s| !s.is_empty());
    let Some(drive) = segments
        .next()
        .filter(|d| d.len() == 2 && d.ends_with(':') && d.as_bytes()[0].is_ascii_alphabetic())
    else {
        return Vec::new();
    };
    // Only folders on the way to `root` or below it are listed.
    let near = |p: &str| {
        below(root, p) || below(p, root) || p.eq_ignore_ascii_case(root.trim_end_matches('\\'))
    };
    let mut found = vec![drive.to_string()];
    for seg in segments {
        found = found
            .iter()
            .flat_map(|base| {
                let names = if seg.contains('*') {
                    subfolders(base).into_iter().filter(|n| glob(seg, n)).collect()
                } else {
                    vec![seg.to_string()]
                };
                names.into_iter().map(move |n| format!("{base}\\{n}"))
            })
            .filter(|p| near(p))
            .collect();
    }
    found.retain(|p| below(p, root));
    found
}

/// `dirs` without repeats and without folders inside another one, so no folder is walked twice.
fn outermost(mut dirs: Vec<String>) -> Vec<String> {
    dirs.sort_by_key(|d| d.to_lowercase());
    let mut out: Vec<String> = Vec::new();
    for d in dirs {
        if !out.iter().any(|o| o.to_lowercase() == d.to_lowercase() || below(&d, o)) {
            out.push(d);
        }
    }
    out
}

#[cfg(test)]
#[path = "wsearch_tests.rs"]
mod tests;

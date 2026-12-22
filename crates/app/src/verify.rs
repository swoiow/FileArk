//! "Verify copies" (Folder Options, off by default): a Paste that copies files into a file system folder runs through
//! rexplorer's own copy (`undo::copy_into`, the shell's progress and conflict dialogs), which reports where each file
//! landed. A worker then reads every source and its copy (`rexplorer_core::verify`); the status bar shows how far it
//! is, Esc stops it, and a message box says "N files verified" or names the copies that differ, could not be read or
//! were not made. A Paste of cut files (a move) keeps the shell's own Paste: a move cannot be checked after the fact.
//! A dual pane copy (Shift+F5, `undo::run_sync`) is verified the same way from `dual::on_sync_done`.

use std::cell::RefCell;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use rexplorer_core::i18n::{tr, trf, trn};
use rexplorer_core::verify::{self, Summary};
use rexplorer_core::{dragdrop, undo};

use super::*;
use crate::mailbox::Mailbox;
use crate::nav::listing;

/// A verification's progress or result is in VERIFY.
pub(crate) const WM_VERIFY: u32 = WM_APP + 29;
pub(crate) static VERIFY: Mailbox<Report> = Mailbox::new();

pub(crate) struct Report {
    id: u64,
    /// (files compared, files to compare)
    step: (usize, usize),
    /// The end: None when stopped.
    done: Option<Option<Summary>>,
}

struct Run {
    id: u64,
    step: (usize, usize),
    cancel: Arc<AtomicBool>,
}

thread_local! {
    /// The verifications running, oldest first (UI thread).
    static RUNS: RefCell<(u64, Vec<Run>)> = const { RefCell::new((0, Vec::new())) };
}

/// Names a message box lists of each kind; the rest are counted.
const MAX_NAMED: usize = 15;

/// Ctrl+V or Paste in the open folder, with "Verify copies" on: copies the clipboard's files here through rexplorer's
/// own copy and verifies them. False (nothing done) when the option is off or this is not such a Paste: the caller
/// runs the shell's.
pub(crate) unsafe fn paste(app: *mut App) -> bool {
    if !(*app).profile.verify_copies {
        return false;
    }
    let Some(dest) = listing(app)
        .map(|l| l.folder.parsing_name.clone())
        .filter(|d| ui::is_fs_path(d))
    else {
        return false;
    };
    let sources = dragdrop::clipboard_paths();
    if sources.is_empty()
        || !sources.iter().all(|s| ui::is_fs_path(s))
        || !dragdrop::clipboard_cut_paths().is_empty()
    {
        return false;
    }
    // Read before the copy runs, as for the shell's Paste: what an undo may take back.
    let plan = list::plan_transfer(&sources, &dest);
    let mut reported = undo::copy_into((*app).hwnd, &sources, &dest, false);
    // A source the engine never reported (cancelled before it, or gone): not verified, never left out.
    let seen: std::collections::HashSet<_> =
        reported.iter().map(|r| r.0.to_ascii_lowercase()).collect();
    let missing: Vec<undo::Copied> = sources
        .iter()
        .filter(|s| !seen.contains(&s.to_ascii_lowercase()))
        .map(|s| (s.clone(), None, windows::Win32::Foundation::E_ABORT))
        .collect();
    reported.extend(missing);
    (*app).undo.record(rexplorer_core::undo::Op::Transfer(plan));
    if !reported.is_empty() {
        start(app, reported);
    }
    true
}

/// Reads each reported copy and its source on a worker (after a Paste, or a dual pane copy `dual::on_sync_done`).
pub(crate) unsafe fn start(app: *mut App, reported: Vec<undo::Copied>) {
    let cancel = Arc::new(AtomicBool::new(false));
    let id = RUNS.with_borrow_mut(|(next, runs)| {
        *next += 1;
        runs.push(Run {
            id: *next,
            step: (0, 0),
            cancel: cancel.clone(),
        });
        *next
    });
    let hwnd = (*app).hwnd.0 as isize;
    std::thread::spawn(move || {
        let pairs = verify::plan(&reported, |p| Path::new(p).is_dir());
        test_delay();
        let mut last = std::time::Instant::now();
        let summary = verify::run(&pairs, &cancel, |done, total| {
            // At most a few updates a second: thousands of small files would flood the window.
            if done == total || last.elapsed().as_millis() >= 200 {
                last = std::time::Instant::now();
                let _ = VERIFY.post(
                    hwnd,
                    WM_VERIFY,
                    Report {
                        id,
                        step: (done, total),
                        done: None,
                    },
                );
            }
        });
        let total = pairs.len();
        let _ = VERIFY.post(
            hwnd,
            WM_VERIFY,
            Report {
                id,
                step: (total, total),
                done: Some(summary),
            },
        );
    });
    ui::update_status(app);
}

/// The smoke check changes a copy while this waits, to show that a copy which differs is named. Test use only.
fn test_delay() {
    if let Some(ms) = std::env::var("REXPLORER_VERIFY_DELAY_MS")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
    {
        std::thread::sleep(std::time::Duration::from_millis(ms.min(10_000)));
    }
}

/// WM_VERIFY: the status bar follows; at the end a message box says what was found.
pub(crate) unsafe fn on_report(app: *mut App) {
    let Some(r) = VERIFY.take((*app).hwnd) else {
        return;
    };
    let known = RUNS.with_borrow_mut(|(_, runs)| {
        let at = runs.iter().position(|x| x.id == r.id)?;
        runs[at].step = r.step;
        if r.done.is_some() {
            runs.remove(at);
        }
        Some(())
    });
    ui::update_status(app);
    if let (Some(()), Some(Some(s))) = (known, r.done) {
        let (text, ok) = message(&s);
        let h = HSTRING::from(text);
        let icon = if ok {
            MB_ICONINFORMATION
        } else {
            MB_ICONWARNING
        };
        MessageBoxW(
            Some((*app).hwnd),
            PCWSTR(h.as_ptr()),
            &HSTRING::from(tr("dlg.verify.title")),
            crate::rtl::message_box() | MB_OK | icon,
        );
    }
}

/// The message box's text, and whether every copy matched.
fn message(s: &Summary) -> (String, bool) {
    let list = |v: Vec<String>| {
        let more = v.len().saturating_sub(MAX_NAMED);
        let mut lines: Vec<String> =
            v.into_iter().take(MAX_NAMED).map(|p| format!("  {p}")).collect();
        if more > 0 {
            lines.push(format!("  {}", trf("dlg.verify.more", &[("count", &more)])));
        }
        lines.join("\n")
    };
    let mut parts = vec![trn("dlg.verify.verified", s.verified as u64)];
    if !s.differ.is_empty() {
        parts.push(format!(
            "{}\n{}",
            trf("dlg.verify.differ", &[("count", &s.differ.len())]),
            list(s.differ.clone())
        ));
    }
    if !s.unreadable.is_empty() {
        parts.push(format!(
            "{}\n{}",
            trf("dlg.verify.unreadable", &[("count", &s.unreadable.len())]),
            list(s.unreadable.iter().map(|(p, e)| format!("{p}: {e}")).collect())
        ));
    }
    if !s.unverified.is_empty() {
        parts.push(format!(
            "{}\n{}",
            trf("dlg.verify.unverified", &[("count", &s.unverified.len())]),
            list(s.unverified.clone())
        ));
    }
    let ok = s.differ.is_empty() && s.unreadable.is_empty() && s.unverified.is_empty();
    (parts.join("\n\n"), ok)
}

/// Esc: stops the verifications running. False when none was.
pub(crate) fn stop() -> bool {
    RUNS.with_borrow_mut(|(_, runs)| {
        runs.iter().for_each(|r| r.cancel.store(true, Ordering::SeqCst));
        !std::mem::take(runs).is_empty()
    })
}

/// The status bar's note while copies are being verified: "Verifying copies: 3 of 10".
pub(crate) fn status() -> Option<String> {
    RUNS.with_borrow(|(_, runs)| {
        let (done, total) = runs.iter().fold((0, 0), |a, r| (a.0 + r.step.0, a.1 + r.step.1));
        (!runs.is_empty()).then(|| {
            if total == 0 {
                tr("status.verify.starting").to_string()
            } else {
                trf("status.verify", &[("done", &done), ("total", &total)])
            }
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_message_says_all_verified_or_names_each_problem() {
        let all = Summary {
            verified: 3,
            ..Default::default()
        };
        assert_eq!(message(&all), (trn("dlg.verify.verified", 3), true));
        let many: Vec<String> = (0..MAX_NAMED + 2).map(|i| format!("c:\\d\\{i}.txt")).collect();
        let bad = Summary {
            verified: 1,
            differ: many,
            unreadable: vec![("c:\\d\\x".into(), "denied".into())],
            unverified: vec!["c:\\s\\y".into()],
        };
        let (text, ok) = message(&bad);
        assert!(!ok);
        assert!(
            text.contains("  c:\\d\\0.txt") && !text.contains(&format!("{}.txt", MAX_NAMED)),
            "{text}"
        );
        assert!(
            text.contains(&trf("dlg.verify.more", &[("count", &2)]))
                && text.contains("c:\\d\\x: denied")
                && text.contains("  c:\\s\\y"),
            "{text}"
        );
    }
}

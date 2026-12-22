//! Details-view row icons, looked up off the UI thread: a slow one (a cold file, a virus scan) holds neither the window
//! nor the folder's first screen. One worker per window, in a single-threaded apartment as the UI thread (a library's
//! items crash on property reads made in the MTA); newest request first, so rows on screen come before rows scrolled
//! past.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use rexplorer_core::com::{ComInit, Pidl};
use rexplorer_core::folder::ShellFolder;
use rexplorer_core::item::ShellItem;
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::Storage::FileSystem::FILE_ATTRIBUTE_DIRECTORY;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW,
    GetMessageW,
    MSG,
    PM_NOREMOVE,
    PeekMessageW,
    PostThreadMessageW,
    WM_APP,
    WM_NULL,
};

use crate::mailbox::Mailbox;

pub(crate) const WM_ROW_ICON: u32 = WM_APP + 21;

/// Row `row`'s icon (`source::shell_icon`), for the listing of `folder` while that row still holds `child`.
pub(crate) struct Found {
    pub folder: Pidl,
    pub child: Pidl,
    pub row: usize,
    pub icon: i32,
}

/// The found icons, one per WM_ROW_ICON.
pub(crate) static FOUND: Mailbox<Found> = Mailbox::new();

struct Ask {
    folder: Pidl,
    child: Pidl,
    row: usize,
}

pub(crate) struct RowIcons {
    queue: Arc<Mutex<Vec<Ask>>>,
    stop: Arc<AtomicBool>,
    /// The worker's thread id once its message queue exists (0 before), for the wake-up posts.
    thread: Arc<AtomicU32>,
    /// Rows asked for since the rows were last replaced: the item's PIDL address (its identity) and its placeholder.
    asked: HashMap<usize, (usize, i32)>,
    /// The icons the rows had before the last reload, by PIDL bytes: an unchanged item's placeholder.
    pub(crate) seen: HashMap<Vec<u8>, i32>,
}

impl RowIcons {
    /// Spawns the worker; each icon it finds is queued in `FOUND` for `hwnd`, which gets WM_ROW_ICON.
    pub(crate) fn start(hwnd: HWND) -> RowIcons {
        let queue = Arc::new(Mutex::new(Vec::<Ask>::new()));
        let (stop, thread) = (
            Arc::new(AtomicBool::new(false)),
            Arc::new(AtomicU32::new(0)),
        );
        let (q, stopped, tid, hwnd) =
            (queue.clone(), stop.clone(), thread.clone(), hwnd.0 as isize);
        std::thread::spawn(move || {
            let _com = ComInit::sta();
            // The queue exists before the id is published, so the first wake-up post cannot fail.
            let mut m = MSG::default();
            let _ = unsafe { PeekMessageW(&mut m, None, 0, 0, PM_NOREMOVE) };
            tid.store(unsafe { GetCurrentThreadId() }, Ordering::SeqCst);
            let mut bound: Option<ShellFolder> = None;
            while !stopped.load(Ordering::SeqCst) {
                let next = q.lock().unwrap_or_else(|e| e.into_inner()).pop();
                let Some(a) = next else {
                    // An STA pumps while it waits: COM calls into it and broadcasts sent to it wait on its messages.
                    if unsafe { GetMessageW(&mut m, None, 0, 0) }.0 <= 0 {
                        break;
                    }
                    unsafe { DispatchMessageW(&m) };
                    continue;
                };
                // Bound here, once per folder: the UI thread's folder object stays in its own apartment.
                if !bound.as_ref().is_some_and(|f| crate::source::same_pidl(&f.pidl, &a.folder)) {
                    bound = ShellFolder::from_pidl(&a.folder).ok();
                }
                // A folder that cannot be bound any more (deleted meanwhile): its rows keep their placeholders.
                let Some(f) = &bound else { continue };
                let item = ShellItem {
                    parent: f.folder.clone(),
                    pidl: a.child.clone(),
                };
                let icon = crate::source::shell_icon(&item, &a.folder);
                let found = Found {
                    folder: a.folder,
                    child: a.child,
                    row: a.row,
                    icon,
                };
                // A window being destroyed (`stop`) takes nothing more: one queued after its last drain comes back.
                let _ =
                    FOUND.post_while(hwnd, WM_ROW_ICON, found, || !stopped.load(Ordering::SeqCst));
            }
        });
        RowIcons {
            queue,
            stop,
            thread,
            asked: HashMap::new(),
            seen: HashMap::new(),
        }
    }

    /// Row `row`'s icon for now, `item` of `folder` (a copy; `id` is the listing's own item's PIDL address): the one
    /// its name and type give (nothing read from disk) while the worker looks up the real one. Once per row and item.
    pub(crate) fn ask(&mut self, row: usize, id: usize, item: &ShellItem, folder: &Pidl) -> i32 {
        if let Some(&(who, shown)) = self.asked.get(&row)
            && who == id
        {
            return shown;
        }
        let shown =
            self.seen
                .get(crate::source::pidl_bytes(&item.pidl))
                .copied()
                .unwrap_or_else(|| {
                    // An item with no file attributes (a drive, a library) is placed by whether the shell calls it a folder.
                    let dir = item
                        .file_attributes()
                        .map_or_else(|| item.is_folder(), |a| a & FILE_ATTRIBUTE_DIRECTORY.0 != 0);
                    crate::source::type_icon(&item.file_name(), dir).1
                });
        self.asked.insert(row, (id, shown));
        let ask = Ask {
            folder: folder.clone(),
            child: item.pidl.clone(),
            row,
        };
        self.queue.lock().unwrap_or_else(|e| e.into_inner()).push(ask);
        self.wake();
        shown
    }

    /// The placeholder row `row` showed while it waited for its icon, which is in now.
    pub(crate) fn answered(&mut self, row: usize) -> Option<i32> {
        self.asked.remove(&row).map(|a| a.1)
    }

    /// The rows were replaced (a navigation, sort, filter or reload): what is still queued for the old ones goes.
    pub(crate) fn reset(&mut self) {
        self.asked.clear();
        self.queue.lock().unwrap_or_else(|e| e.into_inner()).clear();
    }

    /// A request before the worker published its id needs no wake-up: it reads the queue before it first waits.
    fn wake(&self) {
        let tid = self.thread.load(Ordering::SeqCst);
        if tid != 0 {
            let _ = unsafe { PostThreadMessageW(tid, WM_NULL, WPARAM(0), LPARAM(0)) };
        }
    }
}

impl Drop for RowIcons {
    fn drop(&mut self) {
        // Not joined: the worker may be inside a slow lookup and must not stall the UI thread.
        self.stop.store(true, Ordering::SeqCst);
        self.wake();
    }
}

#[cfg(test)]
#[path = "row_icons_tests.rs"]
mod tests;

//! Asynchronous thumbnail/icon loading: a worker thread renders bitmaps and posts them to the window.
#![allow(dead_code)]

use std::collections::VecDeque;
use std::ops::Range;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};

use rexplorer_core::archive::Entry;
use rexplorer_core::com::{ComInit, Pidl};
use rexplorer_core::images;
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::Graphics::Gdi::{DeleteObject, HBITMAP, HGDIOBJ};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW,
    GetMessageW,
    MSG,
    PM_NOREMOVE,
    PeekMessageW,
    PostThreadMessageW,
    WM_NULL,
};

use crate::mailbox::Mailbox;
use crate::{archive_view, views};

/// The request and its result own a single reservation from admission to
/// consumption. Canceled generations do not get their allowance back until
/// their queued/active/result objects are actually dropped.
struct Reservation {
    bytes: u64,
    finished: Arc<AtomicBool>,
    pool: &'static Mutex<(u64, usize)>,
}
const MAX_REQUESTS: usize = 128;
static WORK: Mutex<(u64, usize)> = Mutex::new((0, 0));

impl Reservation {
    fn acquire(size: i32) -> Option<Self> {
        Self::acquire_from(&WORK, size)
    }

    fn acquire_from(pool: &'static Mutex<(u64, usize)>, size: i32) -> Option<Self> {
        // Account the fitted bitmap and a second equally-sized transient copy.
        // COM may allocate additional internal memory; that is not a promise.
        let bytes = images::image_bytes(size).checked_mul(2)?;
        if bytes == 0 || bytes > images::IMAGE_WORK_BYTES {
            return None;
        }
        let mut used = pool.lock().unwrap_or_else(|e| e.into_inner());
        if used.0 > images::IMAGE_WORK_BYTES - bytes || used.1 >= MAX_REQUESTS {
            return None;
        }
        used.0 += bytes;
        used.1 += 1;
        Some(Self {
            bytes,
            finished: Arc::new(AtomicBool::new(false)),
            pool,
        })
    }
}

impl Drop for Reservation {
    fn drop(&mut self) {
        let mut used = self.pool.lock().unwrap_or_else(|e| e.into_inner());
        used.0 -= self.bytes;
        used.1 -= 1;
        self.finished.store(true, Ordering::Release);
    }
}

#[derive(Clone)]
pub(crate) struct Attempt {
    pub id: u64,
    finished: Arc<AtomicBool>,
}

impl Attempt {
    /// A failed post or a canceled queue entry releases its reservation even
    /// when there is no message to receive. A later paint may retry.
    pub fn finished(&self) -> bool {
        self.finished.load(Ordering::Acquire)
    }
}

struct Request {
    gen_: u64,
    id: usize,
    attempt: u64,
    reservation: Reservation,
    abs: Pidl,
    size: i32,
    icon_only: bool,
    /// An archive member to extract and thumbnail; `abs` (its type's icon) when that fails.
    member: Option<(PathBuf, Entry)>,
}

/// `window` before the first scroll: every item.
const ALL: u64 = u32::MAX as u64;

pub struct Thumbs {
    queue: Arc<Mutex<VecDeque<Request>>>,
    stopped: Arc<AtomicBool>,
    gen_: Arc<AtomicU64>,
    /// Items worth rendering, `start << 32 | end`: the worker skips requests outside it.
    window: Arc<AtomicU64>,
    /// The worker's thread id once its message queue exists (0 before), for the wake-up posts.
    thread: Arc<AtomicU32>,
    worker: Option<JoinHandle<()>>,
}

/// A terminal outcome that owns its reservation and any HBITMAP until
/// consumed; a rejected post, old token or destroyed window all follow Drop.
pub struct Done {
    pub id: usize,
    pub attempt: u64,
    pub cancelled: bool,
    pub bitmap: Option<HBITMAP>,
    _reservation: Reservation,
}

// SAFETY: Done exclusively owns an unselected bitmap until the UI takes
// it. The bitmap can be deleted on either thread and reservation is Send.
unsafe impl Send for Done {}

impl Drop for Done {
    fn drop(&mut self) {
        if let Some(b) = self.bitmap.take() {
            let _ = unsafe { DeleteObject(HGDIOBJ(b.0)) };
        }
    }
}

/// The finished bitmaps, one per `msg` the worker posts (the message carries no handle).
pub(crate) static DONE: Mailbox<Done> = Mailbox::new();

/// Deletes bitmaps and releases reservations still queued for the destroyed HWND.
pub(crate) fn forget(hwnd: HWND) {
    DONE.forget(hwnd);
}

/// Spawns the worker; each finished bitmap is queued in `DONE` for `hwnd`, which gets `msg`.
pub fn start(hwnd: HWND, msg: u32) -> Thumbs {
    let queue = Arc::new(Mutex::new(VecDeque::<Request>::new()));
    let requests = queue.clone();
    let stopped = Arc::new(AtomicBool::new(false));
    let stop = stopped.clone();
    let gen_ = Arc::new(AtomicU64::new(0));
    let latest = gen_.clone();
    let window = Arc::new(AtomicU64::new(ALL));
    let win = window.clone();
    let thread_id = Arc::new(AtomicU32::new(0));
    let tid = thread_id.clone();
    let hwnd = hwnd.0 as isize;
    let worker = thread::spawn(move || {
        // An STA: thumbnails of a library's files asked from an MTA crash the process inside thumbcache's own worker
        // (an access violation in Windows.Storage.Search); from an STA they work.
        let _com = ComInit::sta();
        // The queue exists before the id is published, so the first wake-up post cannot fail.
        let mut m = MSG::default();
        let _ = unsafe { PeekMessageW(&mut m, None, 0, 0, PM_NOREMOVE) };
        // The pump test sends to a window of this thread's own: COM gives an apartment one only once it marshals.
        #[cfg(test)]
        let _own = tests::message_window();
        tid.store(unsafe { GetCurrentThreadId() }, Ordering::SeqCst);
        // An STA must pump between requests: COM calls into it and broadcasts sent to it wait on its messages. The
        // sender posts a wake-up after each request and at shutdown; the requests themselves stay in the bounded queue.
        loop {
            if stop.load(Ordering::Acquire) {
                break;
            }
            let r = requests.lock().unwrap_or_else(|e| e.into_inner()).pop_front();
            let Some(r) = r else {
                if unsafe { GetMessageW(&mut m, None, 0, 0) }.0 <= 0 {
                    break;
                }
                unsafe { DispatchMessageW(&m) };
                continue;
            };
            if r.gen_ != latest.load(Ordering::SeqCst) {
                continue;
            }
            if !in_window(&win, r.id & 0xFFFF_FFFF) {
                let _ = DONE.post_while(
                    hwnd,
                    msg,
                    Done {
                        id: r.id,
                        attempt: r.attempt,
                        cancelled: true,
                        bitmap: None,
                        _reservation: r.reservation,
                    },
                    || latest.load(Ordering::SeqCst) == r.gen_,
                );
                continue;
            }
            let extracted = r
                .member
                .as_ref()
                .and_then(|(a, e)| {
                    archive_view::extract_into(a, e, &archive_view::show_dir(a)).ok()
                })
                .and_then(|p| archive_view::path_pidl(&p));
            let bmp = match &extracted {
                Some(abs) => {
                    images::thumbnail(abs, r.size).or_else(|_| images::icon(&r.abs, r.size))
                }
                None if r.icon_only => images::icon(&r.abs, r.size),
                None => images::thumbnail(&r.abs, r.size),
            };
            let fitted = match bmp {
                Ok(bmp) => {
                    // Scaled here: the UI thread only adds the image to its list.
                    let fitted = unsafe { views::fit(bmp, r.size) };
                    let _ = unsafe { DeleteObject(HGDIOBJ(bmp.0)) };
                    fitted
                }
                Err(_) => None,
            };
            // A failure is a terminal outcome, not a silent drop: posted
            // below as `bitmap: None` so the row can leave REQUESTED.
            let Some(bmp) = fitted else {
                let _ = DONE.post_while(
                    hwnd,
                    msg,
                    Done {
                        id: r.id,
                        attempt: r.attempt,
                        cancelled: false,
                        bitmap: None,
                        _reservation: r.reservation,
                    },
                    || latest.load(Ordering::SeqCst) == r.gen_,
                );
                continue;
            };
            // The shell's overlay (shortcut arrow, sync state) goes on the tile as it does on the list's icons.
            if let Some(o) = rexplorer_core::icons::overlay_bitmap(&r.abs) {
                unsafe {
                    views::blend_over(bmp, r.size, o);
                    let _ = DeleteObject(HGDIOBJ(o.0));
                }
            } else {
                // No sync engine overlay: the mark Details draws from the file's attributes (`ShellItem::icon_index`).
                unsafe { views::mark_cloud(bmp, rexplorer_core::item::cloud_state_at(&r.abs)) };
            }
            // Dropping `Thumbs` moves the generation on before the window's `forget`: a bitmap queued after it comes back.
            let _ = DONE.post_while(
                hwnd,
                msg,
                Done {
                    id: r.id,
                    attempt: r.attempt,
                    cancelled: false,
                    bitmap: Some(bmp),
                    _reservation: r.reservation,
                },
                || latest.load(Ordering::SeqCst) == r.gen_,
            );
        }
        stop.store(true, Ordering::Release);
        requests.lock().unwrap_or_else(|e| e.into_inner()).clear();
    });
    Thumbs {
        queue,
        stopped,
        gen_,
        window,
        thread: thread_id,
        worker: Some(worker),
    }
}

impl Thumbs {
    pub fn request(&self, id: usize, abs: Pidl, size: i32, icon_only: bool) -> Option<Attempt> {
        self.send(self.generation(), id, abs, size, icon_only, None)
    }

    /// Archive member `e` of `archive`: extracted under `archive_view::show_dir` and thumbnailed, else `abs`'s icon.
    pub fn request_member(
        &self,
        id: usize,
        abs: Pidl,
        size: i32,
        archive: PathBuf,
        e: Entry,
    ) -> Option<Attempt> {
        self.send(self.generation(), id, abs, size, true, Some((archive, e)))
    }

    #[cfg(test)]
    pub fn request_with_generation(
        &self,
        gen_: u64,
        id: usize,
        abs: Pidl,
        size: i32,
        icon_only: bool,
    ) -> Option<Attempt> {
        self.send(gen_, id, abs, size, icon_only, None)
    }

    fn send(
        &self,
        gen_: u64,
        id: usize,
        abs: Pidl,
        size: i32,
        icon_only: bool,
        member: Option<(PathBuf, Entry)>,
    ) -> Option<Attempt> {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        if gen_ != self.generation() || !self.in_window(id & 0xFFFF_FFFF) {
            return None;
        }
        let reservation = Reservation::acquire(size)?;
        let attempt = Attempt {
            id: NEXT.fetch_add(1, Ordering::Relaxed),
            finished: reservation.finished.clone(),
        };
        let mut requests = self.queue.lock().unwrap_or_else(|e| e.into_inner());
        if self.stopped.load(Ordering::Acquire) {
            return None;
        }
        requests.push_back(Request {
            gen_,
            id,
            attempt: attempt.id,
            reservation,
            abs,
            size,
            icon_only,
            member,
        });
        drop(requests);
        self.wake();
        Some(attempt)
    }

    /// A request before the worker published its id needs no wake-up: it reads the channel before it first waits.
    fn wake(&self) {
        let tid = self.thread.load(Ordering::SeqCst);
        if tid != 0 {
            let _ = unsafe { PostThreadMessageW(tid, WM_NULL, WPARAM(0), LPARAM(0)) };
        }
    }

    /// Navigation happened: queued requests from older generations are skipped, and every item is in the window again.
    pub fn invalidate(&self) {
        self.gen_.fetch_add(1, Ordering::SeqCst);
        self.queue.lock().unwrap_or_else(|e| e.into_inner()).clear();
        self.window.store(ALL, Ordering::SeqCst);
    }

    /// The items on screen plus a lookahead: queued requests for others are skipped.
    pub fn set_window(&self, items: Range<usize>) {
        self.window.store(
            (items.start as u64) << 32 | items.end as u64,
            Ordering::SeqCst,
        );
        // Prune queued work immediately instead of making the STA walk each
        // stale PIDL first. Its reservation/attempt is terminal on drop;
        // in-flight work remains accounted until its actual completion.
        self.queue
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|r| items.contains(&(r.id & 0xFFFF_FFFF)));
    }

    pub fn generation(&self) -> u64 {
        self.gen_.load(Ordering::SeqCst)
    }

    /// Whether a request for item `i` would be rendered now rather than skipped.
    pub fn in_window(&self, i: usize) -> bool {
        in_window(&self.window, i)
    }
}

fn in_window(window: &AtomicU64, i: usize) -> bool {
    let w = window.load(Ordering::SeqCst);
    (w >> 32..w & ALL).contains(&(i as u64))
}

impl Drop for Thumbs {
    fn drop(&mut self) {
        self.stopped.store(true, Ordering::Release);
        self.invalidate();
        // The worker sees the stop flag once it wakes.
        self.wake();
        // Not joined: the worker may be inside a slow shell call and must not stall the UI thread.
        self.worker = None;
    }
}

/// Items the parent should request: `top - lookahead .. top + per_page + lookahead`, clamped to `0..count`.
pub fn visible_range(top: i32, per_page: i32, count: usize, lookahead: i32) -> Range<usize> {
    let end = ((top + per_page + lookahead).max(0) as usize).min(count);
    let start = ((top - lookahead).max(0) as usize).min(end);
    start..end
}

#[cfg(test)]
#[path = "thumbs_tests.rs"]
mod tests;

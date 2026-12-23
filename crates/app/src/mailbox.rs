//! Payloads that workers hand to a window. A message carries no pointer, since any program on the desktop can post
//! one: the payload waits here and the message (lParam 0) only says that one did. A forged message can at most deliver
//! early what a worker already queued.

use std::collections::VecDeque;
use std::sync::{Condvar, Mutex};
use std::time::Duration;

use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

/// The last entry number given, and the entries: (window, number, payload).
type Queue<T> = (u64, VecDeque<(isize, u64, T)>);

/// One queue per message, keyed by the window it was posted to, oldest first.
/// The mutex supplies Sync only for Send payloads; transfer COM identities
/// (PIDLs), never apartment-bound interface pointers.
pub(crate) struct Mailbox<T: Send>(Mutex<Queue<T>>, Condvar);

impl<T: Send> Mailbox<T> {
    pub(crate) const fn new() -> Self {
        Mailbox(Mutex::new((0, VecDeque::new())), Condvar::new())
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Queue<T>> {
        // A panic elsewhere while holding the lock leaves the queue usable.
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Queues `v` for `hwnd` and posts it `msg`; gives `v` back, with nothing left queued, when the post fails (the
    /// window is gone or its queue full).
    pub(crate) fn post(&self, hwnd: isize, msg: u32, v: T) -> Result<(), T> {
        self.post_while(hwnd, msg, v, || true)
    }

    /// `post`, also giving `v` back when `wanted` is false once it is queued. The receiver makes `wanted` false before
    /// its last drain (`forget` or a `take` loop), so a payload queued after that drain is not left behind.
    pub(crate) fn post_while(
        &self,
        hwnd: isize,
        msg: u32,
        v: T,
        wanted: impl Fn() -> bool,
    ) -> Result<(), T> {
        self.post_bounded(hwnd, msg, v, wanted, usize::MAX)
    }

    /// Worker-only streaming admission. At most `limit` payloads may
    /// wait in this mailbox; UI consumption or retirement wakes blocked
    /// producers. No worker holds the queue lock while posting to Win32.
    pub(crate) fn post_bounded(
        &self,
        hwnd: isize,
        msg: u32,
        v: T,
        wanted: impl Fn() -> bool,
        limit: usize,
    ) -> Result<(), T> {
        if limit == 0 || !wanted() {
            return Err(v);
        }
        let n = {
            let mut q = self.lock();
            while q.1.len() >= limit {
                if !wanted() {
                    return Err(v);
                }
                q = self
                    .1
                    .wait_timeout(q, Duration::from_millis(100))
                    .unwrap_or_else(|e| e.into_inner())
                    .0;
            }
            // The bounded callers use atomic predicates; an ordinary
            // post_while retains the original outside-lock predicate.
            if limit != usize::MAX && !wanted() {
                return Err(v);
            }
            q.0 = q.0.wrapping_add(1);
            let n = q.0;
            q.1.push_back((hwnd, n, v));
            n
        };
        if unsafe { PostMessageW(Some(HWND(hwnd as *mut _)), msg, WPARAM(0), LPARAM(0)) }.is_err()
            || !wanted()
        {
            let mut q = self.lock();
            // Not there any more: a forged message already delivered it.
            return match q.1.iter().position(|e| e.1 == n) {
                Some(i) => {
                    let removed = q.1.remove(i);
                    self.1.notify_all();
                    removed.map_or(Ok(()), |entry| Err(entry.2))
                }
                None => Ok(()),
            };
        }
        Ok(())
    }

    /// The oldest payload queued for `hwnd`: one per message.
    pub(crate) fn take(&self, hwnd: HWND) -> Option<T> {
        let mut q = self.lock();
        let i = q.1.iter().position(|e| e.0 == hwnd.0 as isize)?;
        let value = q.1.remove(i)?.2;
        self.1.notify_all();
        Some(value)
    }

    fn remove_matching(&self, remove: impl Fn(&(isize, u64, T)) -> bool) {
        // No resource destructor runs under the lock; VecDeque::extract_if
        // is not stable at the project MSRV.
        let removed: Vec<_> = {
            let mut q = self.lock();
            let mut removed = Vec::new();
            let n = q.1.len();
            for _ in 0..n {
                if let Some(entry) = q.1.pop_front() {
                    if remove(&entry) {
                        removed.push(entry);
                    } else {
                        q.1.push_back(entry);
                    }
                }
            }
            removed
        };
        self.1.notify_all();
        drop(removed);
    }

    /// Drops retired payloads. The caller first retires the matching producer generation
    /// so a racing `post_while` removes anything posted after this drain.
    pub(crate) fn forget_where(&self, retired: impl Fn(&T) -> bool) {
        self.remove_matching(|e| retired(&e.2));
    }

    /// Drops what is still queued for `hwnd`, which is being destroyed.
    pub(crate) fn forget(&self, hwnd: HWND) {
        self.remove_matching(|e| e.0 == hwnd.0 as isize);
    }
}

#[cfg(test)]
#[path = "mailbox_tests.rs"]
mod tests;

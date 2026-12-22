//! Windows benchmark telemetry. Memory and thread peaks are *sampled*, not
//! process-lifetime high-water marks. The latency probe is a dedicated STA
//! thread's message queue, not FileArk's actual GUI or input event latency.
use std::ffi::c_void;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
    mpsc,
};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

type Handle = *mut c_void;
const SAMPLE: Duration = Duration::from_millis(20);
// A system-wide thread snapshot costs more than GetProcessMemoryInfo. Sample
// every fourth tick and also at either end of the timed scenario.
const THREAD_EVERY: usize = 4;
const MAX_WAKE_SAMPLES: usize = 65_536;
const WAKE: u32 = 0x8001; // WM_APP + 1; private queue, no window
const STOP: u32 = 0x8002;
const TH32CS_SNAPTHREAD: u32 = 0x0000_0004;
const COINIT_APARTMENTTHREADED: u32 = 0x2;

#[repr(C)]
#[derive(Default)]
struct MemoryCounters {
    cb: u32,
    page_fault_count: u32,
    peak_working_set_size: usize,
    working_set_size: usize,
    quota_peak_paged_pool_usage: usize,
    quota_paged_pool_usage: usize,
    quota_peak_non_paged_pool_usage: usize,
    quota_non_paged_pool_usage: usize,
    pagefile_usage: usize,
    peak_pagefile_usage: usize,
    private_usage: usize,
}

#[repr(C)]
#[derive(Default)]
struct ThreadEntry {
    size: u32,
    usage: u32,
    thread_id: u32,
    owner_pid: u32,
    base_priority: i32,
    delta_priority: i32,
    flags: u32,
}

#[repr(C)]
#[derive(Default)]
struct FileTime {
    low: u32,
    high: u32,
}
impl FileTime {
    fn ticks(&self) -> u64 {
        (u64::from(self.high) << 32) | u64::from(self.low)
    }
}

#[repr(C)]
#[derive(Default)]
struct Message {
    hwnd: usize,
    message: u32,
    wparam: usize,
    lparam: isize,
    time: u32,
    x: i32,
    y: i32,
    private: u32,
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetCurrentProcess() -> Handle;
    fn GetCurrentProcessId() -> u32;
    fn GetCurrentThreadId() -> u32;
    fn GetProcessTimes(
        process: Handle,
        creation: *mut FileTime,
        exit: *mut FileTime,
        kernel: *mut FileTime,
        user: *mut FileTime,
    ) -> i32;
    fn K32GetProcessMemoryInfo(process: Handle, counters: *mut MemoryCounters, bytes: u32) -> i32;
    fn CreateToolhelp32Snapshot(flags: u32, pid: u32) -> Handle;
    fn Thread32First(snapshot: Handle, entry: *mut ThreadEntry) -> i32;
    fn Thread32Next(snapshot: Handle, entry: *mut ThreadEntry) -> i32;
    fn CloseHandle(object: Handle) -> i32;
}

#[link(name = "user32")]
unsafe extern "system" {
    fn PeekMessageW(message: *mut Message, hwnd: usize, min: u32, max: u32, remove: u32) -> i32;
    fn GetMessageW(message: *mut Message, hwnd: usize, min: u32, max: u32) -> i32;
    fn PostThreadMessageW(tid: u32, message: u32, wparam: usize, lparam: isize) -> i32;
    fn TranslateMessage(message: *const Message) -> i32;
    fn DispatchMessageW(message: *const Message) -> isize;
}

#[link(name = "ole32")]
unsafe extern "system" {
    fn CoInitializeEx(reserved: *mut c_void, mode: u32) -> i32;
    fn CoUninitialize();
}

#[derive(Clone, Copy, Default)]
struct Sample {
    private: u64,
    working: u64,
    threads: u32,
}

fn memory() -> Option<(u64, u64)> {
    let bytes = std::mem::size_of::<MemoryCounters>() as u32;
    let mut c = MemoryCounters {
        cb: bytes,
        ..Default::default()
    };
    // Pseudo process handle is not owned and must not be closed.
    let ok = unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut c, bytes) };
    (ok != 0).then_some((c.private_usage as u64, c.working_set_size as u64))
}

fn thread_count() -> Option<u32> {
    let pid = unsafe { GetCurrentProcessId() };
    let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0) };
    if snapshot as isize == -1 || snapshot.is_null() {
        return None;
    }
    let size = std::mem::size_of::<ThreadEntry>() as u32;
    let mut e = ThreadEntry {
        size,
        ..Default::default()
    };
    let mut count = 0u32;
    let first = unsafe { Thread32First(snapshot, &mut e) } != 0;
    if first {
        loop {
            // Some Windows versions may return a shorter entry.
            if e.size >= 16 && e.owner_pid == pid {
                count = count.saturating_add(1);
            }
            e.size = size;
            if unsafe { Thread32Next(snapshot, &mut e) } == 0 {
                break;
            }
        }
    }
    unsafe { CloseHandle(snapshot) };
    (first && count != 0).then_some(count)
}

fn sample(threads: bool) -> Sample {
    let (private, working) = memory().unwrap_or_default();
    Sample {
        private,
        working,
        threads: if threads {
            thread_count().unwrap_or_default()
        } else {
            0
        },
    }
}

fn cpu() -> Option<u64> {
    let mut created = FileTime::default();
    let mut exited = FileTime::default();
    let mut kernel = FileTime::default();
    let mut user = FileTime::default();
    let ok = unsafe {
        GetProcessTimes(
            GetCurrentProcess(),
            &mut created,
            &mut exited,
            &mut kernel,
            &mut user,
        )
    };
    (ok != 0).then(|| kernel.ticks().saturating_add(user.ticks()))
}

fn elapsed_ns(origin: Instant) -> u64 {
    origin.elapsed().as_nanos().min(u128::from(u64::MAX)) as u64
}

/// Split across both message parameters so the probe works on either pointer
/// width. No dynamically allocated payload is passed through the message queue.
fn split(ticks: u64) -> (usize, isize) {
    (ticks as u32 as usize, (ticks >> 32) as u32 as isize)
}

fn combine(low: usize, high: isize) -> u64 {
    (u64::from(high as u32) << 32) | u64::from(low as u32)
}

#[derive(Default)]
struct Latency {
    values: Vec<f64>,
    max: f64,
    samples: usize,
}
impl Latency {
    fn add(&mut self, ms: f64) {
        self.max = self.max.max(ms);
        // Fixed bound; for extremely long runs keep evenly distributed
        // recent observations via a ring (max still covers the whole run).
        if self.values.len() < MAX_WAKE_SAMPLES {
            self.values.push(ms);
        } else {
            self.values[self.samples % MAX_WAKE_SAMPLES] = ms;
        }
        self.samples = self.samples.saturating_add(1);
    }

    fn finish(mut self) -> (f64, f64) {
        if self.values.is_empty() {
            return (f64::NAN, f64::NAN);
        }
        self.values.sort_unstable_by(f64::total_cmp);
        let i = (self.values.len() * 99).div_ceil(100).saturating_sub(1);
        (self.values[i], self.max)
    }
}

fn sta(origin: Instant, pending: Arc<AtomicBool>, ready: mpsc::Sender<Option<u32>>) -> Latency {
    let mut samples = Latency::default();
    // A real independent STA apartment, with a Win32 thread message pump.
    let hr = unsafe { CoInitializeEx(std::ptr::null_mut(), COINIT_APARTMENTTHREADED) };
    if hr < 0 {
        let _ = ready.send(None);
        return samples;
    }
    let mut msg = Message::default();
    // Force creation of this thread's queue before publishing its ID.
    unsafe { PeekMessageW(&mut msg, 0, 0, 0, 0) };
    if ready.send(Some(unsafe { GetCurrentThreadId() })).is_ok() {
        loop {
            if unsafe { GetMessageW(&mut msg, 0, 0, 0) } <= 0 || msg.message == STOP {
                break;
            }
            if msg.message == WAKE {
                let sent = combine(msg.wparam, msg.lparam);
                let ms = elapsed_ns(origin).saturating_sub(sent) as f64 / 1_000_000.0;
                samples.add(ms);
                pending.store(false, Ordering::Release);
            } else {
                unsafe {
                    TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
        }
    }
    unsafe { CoUninitialize() };
    samples
}

fn wake(origin: Instant, tid: Option<u32>, pending: &AtomicBool) {
    let Some(tid) = tid else { return };
    // Bound the message queue to one outstanding timestamp. If the STA is
    // delayed, that one sample records the full delay instead of flooding it.
    if pending.swap(true, Ordering::AcqRel) {
        return;
    }
    let (low, high) = split(elapsed_ns(origin));
    if unsafe { PostThreadMessageW(tid, WAKE, low, high) } == 0 {
        pending.store(false, Ordering::Release);
    }
}

#[derive(Debug)]
pub struct Stats {
    pub baseline_private: u64,
    pub peak_private: u64,
    pub peak_working: u64,
    pub peak_threads: u32,
    pub baseline_threads: u32,
    pub cpu_ms: f64,
    pub ui_p99_ms: f64,
    pub ui_max_ms: f64,
}

impl Stats {
    fn from_baseline(baseline: Sample) -> Self {
        Self {
            baseline_private: baseline.private,
            peak_private: baseline.private,
            peak_working: baseline.working,
            peak_threads: baseline.threads,
            baseline_threads: baseline.threads,
            cpu_ms: f64::NAN,
            ui_p99_ms: f64::NAN,
            ui_max_ms: f64::NAN,
        }
    }

    fn observe(&mut self, s: Sample) {
        self.peak_private = self.peak_private.max(s.private);
        self.peak_working = self.peak_working.max(s.working);
        self.peak_threads = self.peak_threads.max(s.threads);
    }

    fn set_cpu(&mut self, start: Option<u64>) {
        if let (Some(a), Some(b)) = (start, cpu()) {
            // FILETIME process CPU counters are in 100ns units, summed over threads.
            self.cpu_ms = b.saturating_sub(a) as f64 / 10_000.0;
        }
    }
}

pub struct Probe {
    stop: Arc<AtomicBool>,
    monitor: Option<JoinHandle<Stats>>,
    ui: Option<JoinHandle<Latency>>,
    ui_tid: Option<u32>,
    baseline: Sample,
    cpu_start: Option<u64>,
}

impl Probe {
    pub fn start() -> Self {
        let origin = Instant::now();
        let pending = Arc::new(AtomicBool::new(false));
        let (ui_ready, ui_wait) = mpsc::channel();
        let ui_pending = pending.clone();
        let ui = thread::Builder::new()
            .name("bench-sta-pump".into())
            .spawn(move || sta(origin, ui_pending, ui_ready))
            .ok();
        let ui_tid = ui_wait.recv().ok().flatten();

        let stop = Arc::new(AtomicBool::new(false));
        let monitor_stop = stop.clone();
        let (start, wait) = mpsc::channel::<(Sample, Option<u64>)>();
        let monitor = thread::Builder::new()
            .name("bench-telemetry".into())
            .spawn(move || {
                let Ok((baseline, cpu_start)) = wait.recv() else {
                    return Stats::from_baseline(Sample::default());
                };
                let mut stats = Stats::from_baseline(baseline);
                let mut tick = 0usize;
                while !monitor_stop.load(Ordering::Acquire) {
                    wake(origin, ui_tid, &pending);
                    stats.observe(sample(tick.is_multiple_of(THREAD_EVERY)));
                    tick = tick.wrapping_add(1);
                    thread::park_timeout(SAMPLE);
                }
                stats.observe(sample(true));
                stats.set_cpu(cpu_start);
                stats
            })
            .ok();

        // Both measurement threads exist now: baseline thread and private
        // counts include their fixed cost. The scenario sees the same cost.
        let baseline = sample(true);
        let cpu_start = cpu();
        let _ = start.send((baseline, cpu_start));
        Self {
            stop,
            monitor,
            ui,
            ui_tid,
            baseline,
            cpu_start,
        }
    }

    pub fn finish(mut self) -> Stats {
        self.stop.store(true, Ordering::Release);
        let mut stats = if let Some(monitor) = self.monitor.take() {
            monitor.thread().unpark();
            monitor.join().unwrap_or_else(|_| self.fallback())
        } else {
            self.fallback()
        };
        if let Some(latency) = self.stop_ui() {
            (stats.ui_p99_ms, stats.ui_max_ms) = latency.finish();
        }
        stats
    }

    fn fallback(&self) -> Stats {
        let mut stats = Stats::from_baseline(self.baseline);
        stats.observe(sample(true));
        stats.set_cpu(self.cpu_start);
        stats
    }

    fn stop_ui(&mut self) -> Option<Latency> {
        let ui = self.ui.take()?;
        if let Some(tid) = self.ui_tid.take() {
            // At most one WAKE exists in this private queue. If a transient
            // PostThreadMessage failure occurs, retry while it is still alive.
            while !ui.is_finished() && unsafe { PostThreadMessageW(tid, STOP, 0, 0) } == 0 {
                thread::sleep(Duration::from_millis(1));
            }
        }
        ui.join().ok()
    }
}

impl Drop for Probe {
    fn drop(&mut self) {
        // Also retire the threads if a scenario unwinds before finish().
        self.stop.store(true, Ordering::Release);
        if let Some(monitor) = self.monitor.take() {
            monitor.thread().unpark();
            let _ = monitor.join();
        }
        let _ = self.stop_ui();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timestamp_message_roundtrip() {
        for value in [0, u32::MAX as u64, 0x1234_5678_9abc_def0, u64::MAX] {
            let (low, high) = split(value);
            assert_eq!(combine(low, high), value);
        }
    }

    #[test]
    fn latency_quantile_is_nearest_rank_and_max_is_independent() {
        let mut l = Latency::default();
        for n in 1..=100 {
            l.add(n as f64);
        }
        assert_eq!(l.finish(), (99.0, 100.0));
    }
}

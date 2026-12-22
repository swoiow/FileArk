//! Equivalent synchronous reads and true Windows overlapped IOCP reads.
//! Each job opens one file and reads fixed-size blocks, one outstanding
//! block per file. The IOCP loop is the sole completion consumer.
use super::{Outcome, sched};
use std::{
    cell::RefCell,
    ffi::c_void,
    fs::{File, OpenOptions},
    io::{self, Read},
    os::windows::{fs::OpenOptionsExt, io::AsRawHandle},
    path::{Path, PathBuf},
    time::Instant,
};

const FILES: usize = 16;
const FILE_BYTES: usize = 8 * 1024 * 1024;
const BLOCK: usize = 256 * 1024;
const FILE_FLAG_OVERLAPPED: u32 = 0x4000_0000;
const ERROR_IO_PENDING: i32 = 997;
const INFINITE: u32 = u32::MAX;
type Handle = *mut c_void;

/// Windows OVERLAPPED layout: the union's Offset/OffsetHigh arm is
/// used exclusively. Its size is eight bytes on both Windows ABIs.
#[repr(C)]
struct Overlapped {
    internal: usize,
    internal_high: usize,
    offset: u32,
    offset_high: u32,
    event: Handle,
}
impl Overlapped {
    fn at(offset: usize) -> Self {
        Self {
            internal: 0,
            internal_high: 0,
            offset: offset as u32,
            offset_high: (offset as u64 >> 32) as u32,
            event: std::ptr::null_mut(),
        }
    }
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn CreateIoCompletionPort(
        file: Handle,
        existing: Handle,
        key: usize,
        concurrency: u32,
    ) -> Handle;
    fn ReadFile(
        file: Handle,
        buffer: *mut c_void,
        count: u32,
        bytes: *mut u32,
        overlapped: *mut Overlapped,
    ) -> i32;
    fn GetQueuedCompletionStatus(
        port: Handle,
        bytes: *mut u32,
        key: *mut usize,
        overlapped: *mut *mut Overlapped,
        millis: u32,
    ) -> i32;
    fn CloseHandle(handle: Handle) -> i32;
}

fn file_path(root: &Path, i: usize) -> PathBuf {
    root.join("data").join(format!("f{i}.bin"))
}

// Once overlapped operations have been submitted, unwinding would free
// their buffers before the kernel relinquishes them. Abort the benchmark
// on any failed invariant (including validation), never unwind.
fn fatal(message: impl std::fmt::Display) -> ! {
    eprintln!("file I/O benchmark failed: {message}");
    std::process::abort()
}

fn open(root: &Path, i: usize, asynchronous: bool) -> File {
    let path = file_path(root, i);
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(if asynchronous {
            FILE_FLAG_OVERLAPPED
        } else {
            0
        })
        .open(&path)
        .unwrap_or_else(|e| fatal(format_args!("open {}: {e}", path.display())));
    if file.metadata().unwrap_or_else(|e| fatal(e)).len() != FILE_BYTES as u64 {
        fatal(format_args!("unexpected length of {}", path.display()));
    }
    file
}

fn verify(bytes: &[u8], i: usize) -> u64 {
    // Independent exact fixture validation, not just agreement between
    // potentially incorrect variants. Both variants do the same CPU work.
    let expected = (i + 1) as u8;
    if !bytes.iter().all(|&b| b == expected) {
        fatal(format_args!("data mismatch in fixture f{i}.bin"));
    }
    u64::from(expected) * bytes.len() as u64
}

pub fn blocking(root: &Path, mode: sched::Mode, workers: usize) -> Outcome {
    let mut outcome = sched::run(
        mode,
        workers,
        FILES,
        || RefCell::new(vec![0u8; BLOCK]),
        |i, buffer| {
            let mut buffer = buffer.borrow_mut();
            let mut file = open(root, i, false);
            let mut sum = 0u64;
            for _ in 0..FILE_BYTES / BLOCK {
                file.read_exact(&mut buffer).unwrap_or_else(|e| fatal(e));
                sum += verify(&buffer, i);
            }
            sum
        },
    );
    outcome.work = (FILES * FILE_BYTES) as u64;
    outcome
}

struct Port(Handle);
impl Drop for Port {
    fn drop(&mut self) {
        unsafe {
            CloseHandle(self.0);
        }
    }
}

struct Slot {
    file: Option<File>,
    file_id: usize,
    offset: usize,
    checksum: u64,
    // Slots and buffers remain allocated at fixed addresses until all
    // completions have been removed from the completion queue.
    buffer: Vec<u8>,
    overlapped: Overlapped,
}
impl Slot {
    fn new() -> Self {
        Self {
            file: None,
            file_id: 0,
            offset: 0,
            checksum: 0,
            buffer: vec![0; BLOCK],
            overlapped: Overlapped::at(0),
        }
    }

    fn bind(&mut self, root: &Path, i: usize, port: Handle, key: usize) {
        let file = open(root, i, true);
        let associated = unsafe { CreateIoCompletionPort(file.as_raw_handle(), port, key, 0) };
        if associated != port {
            fatal(io::Error::last_os_error());
        }
        self.file = Some(file);
        self.file_id = i;
        self.offset = 0;
        self.checksum = 0;
    }

    fn submit(&mut self) {
        self.overlapped = Overlapped::at(self.offset);
        let Some(file) = self.file.as_ref() else {
            fatal("unbound slot");
        };
        let ok = unsafe {
            ReadFile(
                file.as_raw_handle(),
                self.buffer.as_mut_ptr().cast(),
                BLOCK as u32,
                std::ptr::null_mut(),
                &mut self.overlapped,
            )
        };
        if ok == 0 {
            let error = io::Error::last_os_error();
            if error.raw_os_error() != Some(ERROR_IO_PENDING) {
                fatal(error);
            }
        }
        // Both immediate success and ERROR_IO_PENDING post a completion
        // packet: FILE_SKIP_COMPLETION_PORT_ON_SUCCESS is not enabled.
    }
}

pub fn iocp(root: &Path, concurrency: usize) -> Outcome {
    let slots_count = concurrency.clamp(1, FILES);
    let started = Instant::now();
    let port =
        Port(unsafe { CreateIoCompletionPort(usize::MAX as Handle, std::ptr::null_mut(), 0, 1) });
    if port.0.is_null() {
        fatal(io::Error::last_os_error());
    }
    // Keep each OVERLAPPED address stable while other slots are processed.
    #[allow(clippy::vec_box)]
    let mut slots: Vec<Box<Slot>> = (0..slots_count).map(|_| Box::new(Slot::new())).collect();
    let mut next = 0;
    let mut finished = 0;
    let mut latencies = Vec::with_capacity(FILES);
    let mut checksum = 0u64;
    for (i, slot) in slots.iter_mut().enumerate() {
        slot.bind(root, next, port.0, i + 1);
        next += 1;
        slot.submit();
    }
    while finished != FILES {
        let (mut bytes, mut key, mut overlapped) = (0u32, 0usize, std::ptr::null_mut());
        let ok = unsafe {
            GetQueuedCompletionStatus(port.0, &mut bytes, &mut key, &mut overlapped, INFINITE)
        };
        if ok == 0 {
            fatal(io::Error::last_os_error());
        }
        let Some(slot) = key.checked_sub(1).and_then(|i| slots.get_mut(i)) else {
            fatal("unexpected IOCP completion key");
        };
        if !std::ptr::eq(overlapped, &slot.overlapped)
            || slot.file.is_none()
            || bytes as usize != BLOCK
        {
            fatal("unexpected IOCP completion pointer or block size");
        }
        slot.checksum += verify(&slot.buffer, slot.file_id);
        slot.offset += bytes as usize;
        if slot.offset == FILE_BYTES {
            checksum = checksum.wrapping_add(sched::combine(slot.file_id, slot.checksum));
            slot.file = None;
            finished += 1;
            latencies.push(started.elapsed());
            if next < FILES {
                slot.bind(root, next, port.0, key);
                next += 1;
                slot.submit();
            }
        } else if slot.offset < FILE_BYTES {
            slot.submit();
        } else {
            fatal("read beyond fixture length");
        }
    }
    Outcome {
        elapsed: started.elapsed(),
        latencies,
        work: (FILES * FILE_BYTES) as u64,
        checksum,
    }
}

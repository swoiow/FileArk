//! SFTP version 3, spoken by rexplorer over the pipes of the ssh.exe that ships with Windows
//! (`ssh.exe -s -l <user> -p <port> -- <host> sftp`). ssh does the cryptography, the host key check against the
//! known_hosts files, the agent and the user's ~/.ssh/config; a password or passphrase it needs is asked by
//! rexplorer.exe itself in its askpass mode (`ASKPASS_ENV`). No window lives here.
//!
//! Server replies are hostile input: every packet is length-checked before anything is allocated for it, every field
//! goes through a bounds-checked reader, a reply for a request never asked ends the session, and a name the server
//! lists is kept only when Windows can hold it as one path step (`usable_name`).

use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, SyncSender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Largest reply accepted; a longer one ends the session before anything is allocated for it.
pub const MAX_PACKET: usize = 256 * 1024;
/// Most entries one folder lists; past it the listing stops and says so.
pub const MAX_ENTRIES: usize = 100_000;
/// Bytes asked per READ and sent per WRITE.
pub const CHUNK: u32 = 32 * 1024;
/// How long one request may take to write and receive its reply.
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(60);
/// How long a login may take: it includes a person reading the host key question or typing a password.
pub const LOGIN_TIMEOUT: Duration = Duration::from_secs(300);
/// Deepest folder a recursive copy or delete goes into: a server that lists a folder inside itself ends there.
pub const MAX_DEPTH: usize = 64;

const FX_OK: u32 = 0;
const FX_EOF: u32 = 1;
const FX_NO_SUCH_FILE: u32 = 2;
const FX_PERMISSION_DENIED: u32 = 3;
const FX_OP_UNSUPPORTED: u32 = 8;

// ---- addresses ----------------------------------------------------------------------------------------------------

/// Why an address is refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AddressError {
    NotSftp,
    /// `sftp://user:password@host`: passwords are never kept in an address.
    Password,
    Host,
    User,
    Port,
    Path,
}

/// `sftp://user@host:port/path`. The password is never part of it: ssh asks for it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Address {
    /// Empty: ssh's own default (the user's config, else the Windows user name).
    pub user: String,
    /// A host name or IPv4 address, or an IPv6 address without its brackets.
    pub host: String,
    pub port: u16,
    /// None: the user's home folder. Else an absolute path, `/` separated, without `.` or `..` steps.
    pub path: Option<String>,
}

/// An `sftp://` address, in any case.
pub fn is_sftp(name: &str) -> bool {
    name.get(..7).is_some_and(|p| p.eq_ignore_ascii_case("sftp://"))
}

fn percent_decode(s: &str) -> Option<String> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            let hex = s.get(i + 1..i + 3)?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// What must be escaped to keep a path step or user name one piece of the address: `%`, the URL's own delimiters,
/// blanks and control characters. Other characters (accents, scripts) are shown as they are.
fn percent_encode(s: &str, keep_slash: bool) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if c.is_control()
            || c.is_whitespace()
            || matches!(c, '%' | '#' | '?' | '@' | ':' | '\\' | '"' | '\'')
            || (c == '/' && !keep_slash)
        {
            let mut buf = [0u8; 4];
            for b in c.encode_utf8(&mut buf).bytes() {
                out.push_str(&format!("%{b:02X}"));
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// A host ssh can only read as a host: letters, digits, `.`, `-` and `_`, never first a `-` or `.` (an option, or no
/// name). Nothing ssh would read as `user@`, a port, a URI or a `%` token.
fn valid_host(h: &str) -> bool {
    !h.is_empty()
        && h.len() <= 253
        && !h.starts_with(['-', '.'])
        && h.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
}

/// An IPv6 address: hex digits, `:` and `.` (an IPv4 tail) only.
fn valid_ipv6(h: &str) -> bool {
    h.contains(':')
        && h.len() <= 45
        && h.chars().all(|c| c.is_ascii_hexdigit() || matches!(c, ':' | '.'))
}

/// A user name by an allow-list: letters of any script, digits, `.`, `_`, `-` (never first: an option), `@` and `\`
/// (`user@domain`, `DOMAIN\user`; never last). No blank and no shell character, so a user name can never become a
/// command where an older ssh puts it into a ProxyCommand, LocalCommand or `Match exec` through `%r` (CVE-2023-51385).
fn valid_user(u: &str) -> bool {
    u.len() <= 256
        && !u.starts_with('-')
        && !u.ends_with('\\')
        && u.chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '.' | '_' | '-' | '@' | '\\'))
}

/// `path` as absolute `/` steps without `.`, `..` or empty steps; None for a control character.
fn clean_path(path: &str) -> Option<String> {
    if path.chars().any(char::is_control) {
        return None;
    }
    let mut steps: Vec<&str> = Vec::new();
    for s in path.split('/') {
        match s {
            "" | "." => {}
            ".." => {
                steps.pop();
            }
            s => steps.push(s),
        }
    }
    Some(format!("/{}", steps.join("/")))
}

impl Address {
    pub fn parse(text: &str) -> Result<Address, AddressError> {
        let text = text.trim();
        if !is_sftp(text) {
            return Err(AddressError::NotSftp);
        }
        let rest = &text[7..];
        let (auth, path) = match rest.find('/') {
            Some(i) => (&rest[..i], Some(&rest[i..])),
            None => (rest, None),
        };
        // The user info ends at the last `@`, as in `connect::redact`.
        let (user, hostport) = match auth.rfind('@') {
            Some(at) => (&auth[..at], &auth[at + 1..]),
            None => ("", auth),
        };
        if user.contains(':') {
            return Err(AddressError::Password);
        }
        let user = percent_decode(user).filter(|u| valid_user(u)).ok_or(AddressError::User)?;
        let (host, port) = if let Some(v6) = hostport.strip_prefix('[') {
            let end = v6.find(']').ok_or(AddressError::Host)?;
            let host = &v6[..end];
            if !valid_ipv6(host) {
                return Err(AddressError::Host);
            }
            (host, &v6[end + 1..])
        } else {
            let end = hostport.find(':').unwrap_or(hostport.len());
            let host = &hostport[..end];
            if !valid_host(host) {
                return Err(AddressError::Host);
            }
            (host, &hostport[end..])
        };
        let port = match port {
            "" => 22,
            p => p
                .strip_prefix(':')
                .and_then(|p| p.parse::<u16>().ok())
                .filter(|&p| p > 0)
                .ok_or(AddressError::Port)?,
        };
        let path = match path {
            None => None,
            Some(p) => {
                Some(percent_decode(p).and_then(|p| clean_path(&p)).ok_or(AddressError::Path)?)
            }
        };
        Ok(Address {
            user,
            host: host.to_string(),
            port,
            path,
        })
    }

    /// The address as text: what the address bar, the title and the saved session show. Never holds a password.
    pub fn to_url(&self) -> String {
        let mut url = String::from("sftp://");
        if !self.user.is_empty() {
            url.push_str(&percent_encode(&self.user, false));
            url.push('@');
        }
        if self.host.contains(':') {
            url.push_str(&format!("[{}]", self.host));
        } else {
            url.push_str(&self.host);
        }
        if self.port != 22 {
            url.push_str(&format!(":{}", self.port));
        }
        if let Some(p) = &self.path {
            url.push_str(&percent_encode(p, true));
        }
        url
    }

    /// The same server at `path`.
    pub fn at(&self, path: &str) -> Address {
        Address {
            path: clean_path(path),
            ..self.clone()
        }
    }

    /// Which session serves this address: one per user, host and port.
    pub fn server(&self) -> String {
        format!("{}@{}:{}", self.user, self.host, self.port)
    }
}

/// `dir/name` for a path built by rexplorer: `name` has passed `usable_name`.
pub fn join(dir: &str, name: &str) -> String {
    if dir.ends_with('/') {
        format!("{dir}{name}")
    } else {
        format!("{dir}/{name}")
    }
}

/// The parent of absolute path `p`; None for `/`.
pub fn parent(p: &str) -> Option<String> {
    let t = p.trim_end_matches('/');
    if t.is_empty() {
        return None;
    }
    Some(match t.rfind('/') {
        Some(0) | None => "/".to_string(),
        Some(i) => t[..i].to_string(),
    })
}

// ---- names ---------------------------------------------------------------------------------------------------------

/// A name the server lists, when Windows can hold it as one path step and rexplorer may show and copy it: valid
/// UTF-8, not empty, `.` or `..`, no separator, no character Windows refuses in a name, no control character, no
/// trailing dot or space, no device name (CON, com1.txt) and at most 255 UTF-16 units. The rest of the archive rule
/// (`archive::escapes`) applies as is.
pub fn usable_name(raw: &[u8]) -> Option<&str> {
    let s = std::str::from_utf8(raw).ok()?;
    let bad = s.is_empty()
        || s.contains(['/', '\\', '<', '>', '"', '|', '?', '*'])
        || s.encode_utf16().count() > 255
        || crate::archive::escapes(s);
    (!bad).then_some(s)
}

// ---- packets ------------------------------------------------------------------------------------------------------

/// What a reply's attributes say. Absent fields are None.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Attrs {
    pub size: Option<u64>,
    pub perm: Option<u32>,
    pub mtime: Option<u32>,
}

impl Attrs {
    fn kind(&self) -> u32 {
        self.perm.unwrap_or(0) & 0o170_000
    }
    pub fn is_dir(&self) -> bool {
        self.kind() == 0o040_000
    }
    pub fn is_link(&self) -> bool {
        self.kind() == 0o120_000
    }
}

/// A batch of names a server lists, as it sent them, with their attributes.
pub type Names = Vec<(Vec<u8>, Attrs)>;

/// One reply, its id already matched.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reply {
    Status(u32, String),
    Handle(Vec<u8>),
    Data(Vec<u8>),
    Name(Names),
    Attrs(Attrs),
}

/// A reader over one packet that fails instead of panicking on a short or lying packet.
struct Buf<'a>(&'a [u8]);

impl Buf<'_> {
    fn take(&mut self, n: usize) -> Option<&[u8]> {
        let (a, b) = (self.0.get(..n)?, self.0.get(n..)?);
        self.0 = b;
        Some(a)
    }
    fn u32(&mut self) -> Option<u32> {
        Some(u32::from_be_bytes(self.take(4)?.try_into().ok()?))
    }
    fn u64(&mut self) -> Option<u64> {
        Some(u64::from_be_bytes(self.take(8)?.try_into().ok()?))
    }
    fn string(&mut self) -> Option<&[u8]> {
        let n = self.u32()? as usize;
        self.take(n)
    }
    fn attrs(&mut self) -> Option<Attrs> {
        let f = self.u32()?;
        let mut a = Attrs::default();
        if f & 1 != 0 {
            a.size = Some(self.u64()?);
        }
        if f & 2 != 0 {
            self.take(8)?;
        }
        if f & 4 != 0 {
            a.perm = Some(self.u32()?);
        }
        if f & 8 != 0 {
            self.u32()?;
            a.mtime = Some(self.u32()?);
        }
        if f & 0x8000_0000 != 0 {
            // Each pair takes at least 8 bytes, so a lying count stops at the packet's end.
            for _ in 0..self.u32()? {
                self.string()?;
                self.string()?;
            }
        }
        Some(a)
    }
}

/// A VERSION packet: None unless it is version 3, else whether its extensions offer `posix-rename@openssh.com`.
pub(crate) fn version_extensions(pkt: &[u8]) -> Option<bool> {
    let mut b = Buf(pkt.get(1..)?);
    if pkt.first() != Some(&2) || b.u32() != Some(3) {
        return None;
    }
    // (name, data) pairs; a cut-short pair ends the list.
    let mut posix = false;
    while let Some(is_posix) = b.string().map(|n| n == b"posix-rename@openssh.com")
        && b.string().is_some()
    {
        posix |= is_posix;
    }
    Some(posix)
}

/// A reply packet (type byte, then the body) as its request id and what it says; None when malformed.
pub fn parse_reply(pkt: &[u8]) -> Option<(u32, Reply)> {
    let (&t, body) = pkt.split_first()?;
    let mut b = Buf(body);
    let id = b.u32()?;
    let reply = match t {
        101 => {
            let code = b.u32()?;
            // The message is optional in version 3 (some servers send none).
            let msg =
                b.string().map(|m| String::from_utf8_lossy(m).into_owned()).unwrap_or_default();
            Reply::Status(code, msg)
        }
        102 => Reply::Handle(b.string()?.to_vec()),
        103 => Reply::Data(b.string()?.to_vec()),
        104 => {
            let n = b.u32()?;
            // Grown as entries parse, never sized from the count.
            let mut v = Vec::new();
            for _ in 0..n {
                let name = b.string()?.to_vec();
                b.string()?; // longname: display text, never parsed
                v.push((name, b.attrs()?));
            }
            Reply::Name(v)
        }
        105 => Reply::Attrs(b.attrs()?),
        _ => return None,
    };
    Some((id, reply))
}

/// What any reply packet keeps through `parse_reply`: it parses or is refused, never panics; a listing's names that
/// pass `usable_name` stay one step inside a destination folder. The seeded test and fuzz/'s target run it.
#[cfg(any(test, fuzzing))]
pub fn fuzz_check(pkt: &[u8]) {
    let _ = version_extensions(pkt);
    let dest = Path::new("C:\\dest");
    if let Some((_, Reply::Name(v))) = parse_reply(pkt) {
        for (raw, _) in v {
            if let Some(n) = usable_name(&raw) {
                let p = dest.join(n);
                assert_eq!(p.parent(), Some(dest), "{raw:?}");
                assert!(!n.contains(['/', '\\', ':']), "{raw:?}");
            }
        }
    }
}

fn string(b: &[u8]) -> Vec<u8> {
    let mut v = (b.len() as u32).to_be_bytes().to_vec();
    v.extend_from_slice(b);
    v
}

// ---- errors -------------------------------------------------------------------------------------------------------

/// Why a session, a transfer or ssh itself failed. The text is the message shown, already in the user's language;
/// `kind` keeps the caller's distinctions (cancel is `Interrupted`, a missing file `NotFound`, and so on).
#[derive(Debug)]
pub struct SessionError(io::Error);

impl SessionError {
    pub fn kind(&self) -> io::ErrorKind {
        self.0.kind()
    }
}

impl std::fmt::Display for SessionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}

impl std::error::Error for SessionError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.0)
    }
}

impl From<io::Error> for SessionError {
    fn from(e: io::Error) -> SessionError {
        SessionError(e)
    }
}

fn fail(text: impl Into<String>) -> io::Error {
    io::Error::other(text.into())
}

/// Text from the server or from ssh, safe to show: control characters escaped, at most `max` characters.
pub fn shown_text(s: &str, max: usize) -> String {
    let mut out: String = s
        .chars()
        .flat_map(|c| {
            if c.is_control() {
                c.escape_default().collect::<Vec<_>>()
            } else {
                vec![c]
            }
        })
        .take(max)
        .collect();
    if s.chars().count() > max {
        out.push('…');
    }
    out
}

fn status_error(code: u32, msg: &str) -> io::Error {
    use crate::i18n::{tr, trf};
    match code {
        FX_NO_SUCH_FILE => io::Error::new(io::ErrorKind::NotFound, tr("err.sftp_no_such_file")),
        FX_PERMISSION_DENIED => {
            io::Error::new(io::ErrorKind::PermissionDenied, tr("err.sftp_denied"))
        }
        FX_OP_UNSUPPORTED => io::Error::new(
            io::ErrorKind::Unsupported,
            trf("err.sftp_server", &[("error", &shown_text(msg, 200))]),
        ),
        _ => fail(trf("err.sftp_server", &[("error", &shown_text(msg, 200))])),
    }
}

/// Why ssh ended before or during the session, from what it wrote to stderr (the local ssh.exe's own English text).
pub fn ssh_failure(stderr: &str) -> SessionError {
    ssh_failure_io(stderr).into()
}

fn ssh_failure_io(stderr: &str) -> io::Error {
    use crate::i18n::{tr, trf};
    if stderr.contains("REMOTE HOST IDENTIFICATION HAS CHANGED")
        || stderr.contains("Host key for") && stderr.contains("has changed")
    {
        // "Offending ED25519 key in C:\\Users\\x/.ssh/known_hosts:3"
        let place = stderr.lines().find_map(|l| {
            l.split_once("key in ")
                .filter(|_| l.starts_with("Offending"))
                .map(|(_, p)| p.trim().to_string())
        });
        // ssh writes the path with its backslashes doubled, or as rexplorer gave it (`ssh_file`: with `/`).
        let place = place
            .map(|p| shown_text(&p.replace("\\\\", "\\").replace('/', "\\"), 300))
            .unwrap_or_default();
        return io::Error::new(
            io::ErrorKind::PermissionDenied,
            trf("err.sftp_key_changed", &[("place", &place)]),
        );
    }
    let (kind, key) = if stderr.contains("Host key verification failed") {
        (io::ErrorKind::PermissionDenied, "err.sftp_host_untrusted")
    } else if stderr.contains("Permission denied")
        || stderr.contains("Too many authentication failures")
    {
        (io::ErrorKind::PermissionDenied, "err.sftp_login")
    } else if stderr.contains("Could not resolve hostname") {
        (io::ErrorKind::NotFound, "err.sftp_resolve")
    } else if stderr.contains("Connection refused")
        || stderr.contains("timed out")
        || stderr.contains("Connection reset")
    {
        (io::ErrorKind::ConnectionRefused, "err.sftp_unreachable")
    } else {
        let last = stderr.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("");
        return io::Error::new(
            io::ErrorKind::ConnectionAborted,
            trf("err.sftp_lost", &[("error", &shown_text(last.trim(), 200))]),
        );
    };
    io::Error::new(kind, tr(key))
}

// ---- the session --------------------------------------------------------------------------------------------------

/// The pipes of the process that speaks SFTP: ssh.exe, or in tests a server half on the other end.
pub struct Transport {
    pub reader: Box<dyn Read + Send>,
    pub writer: Box<dyn Write + Send>,
    pub child: Option<Spawned>,
    /// What the process writes to stderr, at most 64 KiB of it.
    pub stderr: Arc<Mutex<Vec<u8>>>,
}

/// A started process and the job it runs in: ending the job ends it and every process it started (the askpass prompt,
/// a ProxyCommand), and so does closing the job's last handle, when the session or rexplorer itself ends.
pub struct Spawned {
    child: Child,
    job: Job,
}

impl Spawned {
    pub fn pid(&self) -> u32 {
        self.child.id()
    }

    /// Ends only this owned process tree. Reap normally, but a stalled
    /// kernel I/O cancellation must not hold the shutting-down session forever.
    pub fn kill(&mut self) {
        self.job.terminate();
        terminate_child(&mut self.child);
    }
}

/// A child can remain in termination while Windows cancels pending driver
/// I/O. Stop waiting after the budget; the job's close remains the fallback.
fn terminate_child(child: &mut Child) {
    let _ = child.kill();
    let until = Instant::now() + Duration::from_secs(1);
    loop {
        match child.try_wait() {
            Ok(Some(_)) | Err(_) => return,
            Ok(None) if Instant::now() >= until => {
                crate::crash::log("sftp: owned child termination not observable within 1 s");
                return;
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(20)),
        }
    }
}

/// A job object with KILL_ON_JOB_CLOSE. Its handle is not inheritable, so no process in it keeps it alive.
pub struct Job(isize);

impl Job {
    pub fn new() -> Result<Job, SessionError> {
        use windows::Win32::System::JobObjects::*;
        unsafe {
            let job = Job(CreateJobObjectW(None, None).map_err(io::Error::from)?.0 as isize);
            let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let size = std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32;
            SetInformationJobObject(
                job.handle(),
                JobObjectExtendedLimitInformation,
                &info as *const _ as *const _,
                size,
            )
            .map_err(io::Error::from)?;
            Ok(job)
        }
    }

    fn handle(&self) -> windows::Win32::Foundation::HANDLE {
        windows::Win32::Foundation::HANDLE(self.0 as *mut _)
    }

    fn terminate(&self) {
        let _ = unsafe { windows::Win32::System::JobObjects::TerminateJobObject(self.handle(), 1) };
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        if self.0 != 0 {
            let _ = unsafe { windows::Win32::Foundation::CloseHandle(self.handle()) };
        }
    }
}

/// Starts `cmd` suspended, puts it in `job`, then lets it run: it is in the job before its first instruction, so
/// nothing it starts can escape. A failed step ends the child and is the error: no process runs outside the job.
pub fn start_in_job(cmd: &mut Command, job: &Job) -> Result<Child, SessionError> {
    use std::os::windows::io::AsRawHandle;
    use std::os::windows::process::CommandExt;

    use windows::Win32::System::JobObjects::AssignProcessToJobObject;
    // CREATE_NO_WINDOW (ssh has no console, so it asks through SSH_ASKPASS) | CREATE_SUSPENDED.
    let mut child = cmd.creation_flags(0x0800_0000 | 0x0000_0004).spawn()?;
    let handle = windows::Win32::Foundation::HANDLE(child.as_raw_handle());
    let started = unsafe { AssignProcessToJobObject(job.handle(), handle) }
        .map_err(|e| SessionError::from(io::Error::from(e)))
        .and_then(|_| resume(child.id()));
    if let Err(e) = started {
        terminate_child(&mut child);
        crate::crash::log(&format!(
            "sftp: {} not started in its job ({e})",
            cmd.get_program().to_string_lossy()
        ));
        return Err(fail(crate::i18n::trf("err.sftp_job", &[("error", &e)])).into());
    }
    Ok(child)
}

/// Lets the threads of suspended process `pid` run (a process created suspended has its one thread).
fn resume(pid: u32) -> Result<(), SessionError> {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Diagnostics::ToolHelp::*;
    use windows::Win32::System::Threading::{OpenThread, ResumeThread, THREAD_SUSPEND_RESUME};
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0).map_err(io::Error::from)?;
        let mut t = THREADENTRY32 {
            dwSize: std::mem::size_of::<THREADENTRY32>() as u32,
            ..Default::default()
        };
        let mut resumed = 0;
        let mut more = Thread32First(snap, &mut t).is_ok();
        while more {
            if t.th32OwnerProcessID == pid
                && let Ok(h) = OpenThread(THREAD_SUSPEND_RESUME, false, t.th32ThreadID)
            {
                resumed += (ResumeThread(h) != u32::MAX) as usize;
                let _ = CloseHandle(h);
            }
            more = Thread32Next(snap, &mut t).is_ok();
        }
        let _ = CloseHandle(snap);
        if resumed == 0 {
            Err(fail("its thread was not resumed").into())
        } else {
            Ok(())
        }
    }
}

impl Transport {
    /// The pipes of `cmd`, started in a job of its own (`start_in_job`) with its stderr read on a thread of its own
    /// (so ssh never blocks on a full pipe).
    pub fn spawn(cmd: &mut Command) -> Result<Transport, SessionError> {
        let job = Job::new()?;
        let child = start_in_job(
            cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()),
            &job,
        )?;
        let mut child = Spawned { child, job };
        let (Some(reader), Some(writer), Some(mut err)) = (
            child.child.stdout.take(),
            child.child.stdin.take(),
            child.child.stderr.take(),
        ) else {
            child.kill();
            return Err(fail("no pipes").into());
        };
        let stderr = Arc::new(Mutex::new(Vec::new()));
        let keep = stderr.clone();
        std::thread::spawn(move || {
            let mut buf = [0u8; 4096];
            while let Ok(n @ 1..) = err.read(&mut buf) {
                let mut k = keep.lock().unwrap_or_else(|e| e.into_inner());
                let room = (64 * 1024usize).saturating_sub(k.len()).min(n);
                k.extend_from_slice(&buf[..room]);
            }
        });
        Ok(Transport {
            reader: Box::new(reader),
            writer: Box::new(writer),
            child: Some(child),
            stderr,
        })
    }
}

/// One SFTP session. Requests go one at a time: each call sends one request and waits for its reply. Both the write
/// and the wait are bounded: past the time limit, or once `abort` is set, the process is ended, which breaks the pipes.
pub struct Session {
    /// To the writer thread; None once the session ended.
    packets: Option<SyncSender<Vec<u8>>>,
    written: Receiver<io::Result<()>>,
    replies: Receiver<io::Result<Vec<u8>>>,
    /// Set by the reader when it stopped: the process ended, or the server sent a packet nobody asked for.
    reader_gone: Arc<AtomicBool>,
    child: Option<Spawned>,
    stderr: Arc<Mutex<Vec<u8>>>,
    id: u32,
    /// Combined write and reply budget; `REQUEST_TIMEOUT` unless a test sets less.
    pub timeout: Duration,
    abort: Arc<AtomicBool>,
    dead: bool,
    /// The server offers `posix-rename@openssh.com`: a rename that replaces the target in one step.
    posix_rename: bool,
}

/// Reads whole packets on a thread of its own, so a wait can time out and be cancelled: a pipe read cannot. One
/// request is in flight at a time, so one reply at most waits to be taken: a second packet before it was taken is one
/// nobody asked for, and the reader stops there (the session then ends). Nothing a server sends piles up.
fn read_packets(
    mut r: Box<dyn Read + Send>,
    tx: SyncSender<io::Result<Vec<u8>>>,
    gone: Arc<AtomicBool>,
) {
    loop {
        let mut len = [0u8; 4];
        let got = r.read_exact(&mut len).and_then(|_| {
            let n = u32::from_be_bytes(len) as usize;
            if n == 0 || n > MAX_PACKET {
                return Err(fail(crate::i18n::trf(
                    "err.sftp_protocol",
                    &[("what", &format!("a packet of {n} bytes"))],
                )));
            }
            let mut pkt = vec![0u8; n];
            r.read_exact(&mut pkt)?;
            Ok(pkt)
        });
        let end = got.is_err();
        if tx.try_send(got).is_err() || end {
            gone.store(true, Ordering::SeqCst);
            return;
        }
    }
}

/// Writes each packet to the process on a thread of its own, so a write that cannot go on (a server that stopped
/// reading) is waited for with a time limit. It ends when the pipe breaks or the session lets go of it.
fn write_packets(
    mut w: Box<dyn Write + Send>,
    rx: Receiver<Vec<u8>>,
    done: SyncSender<io::Result<()>>,
) {
    for pkt in rx {
        let r = w.write_all(&pkt).and_then(|_| w.flush());
        let end = r.is_err();
        if done.send(r).is_err() || end {
            return;
        }
    }
}

/// One monotonic budget shared by the write and the reply, not two timers.
struct Deadline {
    started: Instant,
    budget: Duration,
}

impl Deadline {
    fn new(budget: Duration) -> Self {
        Self {
            started: Instant::now(),
            budget,
        }
    }

    fn left(&self) -> Duration {
        self.budget.saturating_sub(self.started.elapsed())
    }
}

impl Session {
    /// Starts SFTP on `t`: INIT, then the server's VERSION, which must be 3. Waits up to `login` (a person may be
    /// answering ssh's questions meanwhile); `stop` gives up early (the tab went elsewhere), ending the process.
    pub fn start(
        t: Transport,
        login: Duration,
        stop: &dyn Fn() -> bool,
    ) -> Result<Session, SessionError> {
        let (tx, replies) = mpsc::sync_channel(1);
        let (packets, rx) = mpsc::sync_channel(1);
        let (done, written) = mpsc::sync_channel(1);
        let gone = Arc::new(AtomicBool::new(false));
        let (reader, writer, keep) = (t.reader, t.writer, gone.clone());
        std::thread::spawn(move || read_packets(reader, tx, keep));
        std::thread::spawn(move || write_packets(writer, rx, done));
        let mut s = Session {
            packets: Some(packets),
            written,
            replies,
            reader_gone: gone,
            child: t.child,
            stderr: t.stderr,
            id: 0,
            timeout: REQUEST_TIMEOUT,
            abort: Default::default(),
            dead: false,
            posix_rename: false,
        };
        let deadline = Deadline::new(login);
        let mut submitted = false;
        s.send(&[1, 0, 0, 0, 3], &deadline, stop, &mut submitted)?;
        let pkt = s.wait(&deadline, stop)?;
        match version_extensions(&pkt) {
            Some(posix) => s.posix_rename = posix,
            None => return Err(s.broken("not SFTP version 3").into()),
        }
        Ok(s)
    }

    /// Ends the session now: ssh and everything it started.
    pub fn end(&mut self) {
        self.kill();
    }

    /// Whether the session ended (ssh exited, a timeout, a protocol error): every later call fails.
    pub fn is_dead(&self) -> bool {
        self.dead || self.reader_gone.load(Ordering::SeqCst)
    }

    /// Set from any thread, without the session's lock, it ends the request in flight (within 200 ms) and the session.
    pub fn abort_flag(&self) -> Arc<AtomicBool> {
        self.abort.clone()
    }

    /// The ssh process, while it runs.
    pub fn pid(&self) -> Option<u32> {
        self.child.as_ref().map(Spawned::pid)
    }

    /// Hands `pkt` to the writer thread and waits until it is written, at most `limit`.
    fn send(
        &mut self,
        pkt: &[u8],
        deadline: &Deadline,
        stop: &dyn Fn() -> bool,
        submitted: &mut bool,
    ) -> Result<(), SessionError> {
        if self.dead {
            return Err(fail(crate::i18n::tr("err.sftp_closed")).into());
        }
        // A fast-responding server must not bypass retirement merely by
        // never timing out. Do not start a further request after abort.
        if let Some(e) = self.gave_up(deadline.left(), stop) {
            return Err(e.into());
        }
        let mut out = (pkt.len() as u32).to_be_bytes().to_vec();
        out.extend_from_slice(pkt);
        if self.packets.as_ref().is_none_or(|tx| tx.try_send(out).is_err()) {
            return Err(self.ended().into());
        }
        *submitted = true;
        loop {
            let left = deadline.left();
            if let Some(e) = self.gave_up(left, stop) {
                return Err(e.into());
            }
            match self.written.recv_timeout(left.min(Duration::from_millis(200))) {
                Ok(Ok(())) => return Ok(()),
                Ok(Err(_)) | Err(RecvTimeoutError::Disconnected) => {
                    return Err(self.ended().into());
                }
                Err(RecvTimeoutError::Timeout) => {
                    if let Some(e) = self.gave_up(left, stop) {
                        return Err(e.into());
                    }
                }
            }
        }
    }

    /// After a wait found nothing: the session ends when `stop` or `abort` say so or no time is `left`.
    fn gave_up(&mut self, left: Duration, stop: &dyn Fn() -> bool) -> Option<io::Error> {
        if stop() || self.abort.load(Ordering::SeqCst) {
            self.kill();
            return Some(io::Error::new(
                io::ErrorKind::Interrupted,
                crate::i18n::tr("err.sftp_cancelled"),
            ));
        }
        if left.is_zero() {
            self.kill();
            return Some(io::Error::new(
                io::ErrorKind::TimedOut,
                crate::i18n::tr("err.sftp_timeout"),
            ));
        }
        None
    }

    /// Ends the session: the process and everything it started are ended and reaped, and the writer thread let go.
    fn kill(&mut self) {
        self.dead = true;
        self.packets = None;
        if let Some(mut c) = self.child.take() {
            c.kill();
            // Closing its non-inheritable job handle is the final kill-on-close boundary.
        }
    }

    /// A protocol error: the session ends.
    fn broken(&mut self, what: &str) -> io::Error {
        self.kill();
        fail(crate::i18n::trf("err.sftp_protocol", &[("what", &what)]))
    }

    /// The process ended or its pipe broke: why, from its stderr.
    fn ended(&mut self) -> io::Error {
        // Give ssh a moment to finish writing why it stopped.
        if let Some(c) = self.child.as_mut() {
            let until = Instant::now() + Duration::from_secs(2);
            while matches!(c.child.try_wait(), Ok(None)) && Instant::now() < until {
                std::thread::sleep(Duration::from_millis(20));
            }
        }
        self.kill();
        std::thread::sleep(Duration::from_millis(50)); // the stderr thread reads what is left
        let text = String::from_utf8_lossy(&self.stderr.lock().unwrap_or_else(|e| e.into_inner()))
            .into_owned();
        ssh_failure_io(&text)
    }

    fn wait(
        &mut self,
        deadline: &Deadline,
        stop: &dyn Fn() -> bool,
    ) -> Result<Vec<u8>, SessionError> {
        if self.dead {
            return Err(fail(crate::i18n::tr("err.sftp_closed")).into());
        }
        loop {
            let left = deadline.left();
            if let Some(e) = self.gave_up(left, stop) {
                return Err(e.into());
            }
            match self.replies.recv_timeout(left.min(Duration::from_millis(200))) {
                Ok(Ok(pkt)) => return Ok(pkt),
                Ok(Err(e))
                    if e.kind() == io::ErrorKind::UnexpectedEof
                        || e.kind() == io::ErrorKind::BrokenPipe =>
                {
                    return Err(self.ended().into());
                }
                Ok(Err(e)) => {
                    self.kill();
                    return Err(e.into());
                }
                Err(RecvTimeoutError::Disconnected) => return Err(self.ended().into()),
                Err(RecvTimeoutError::Timeout) => {
                    if let Some(e) = self.gave_up(left, stop) {
                        return Err(e.into());
                    }
                }
            }
        }
    }

    /// Sends request `t` with a fresh id and returns its reply. A reply for any other id ends the session.
    pub fn call(&mut self, t: u8, body: &[u8]) -> Result<Reply, SessionError> {
        self.id = self.id.wrapping_add(1);
        let mut pkt = vec![t];
        pkt.extend_from_slice(&self.id.to_be_bytes());
        pkt.extend_from_slice(body);
        let deadline = Deadline::new(self.timeout);
        let mut submitted = false;
        let result = (|| {
            self.send(&pkt, &deadline, &|| false, &mut submitted)?;
            let reply = self.wait(&deadline, &|| false)?;
            match parse_reply(&reply) {
                Some((id, r)) if id == self.id => Ok(r),
                Some(_) => Err(self.broken("a reply to no request").into()),
                None => Err(self.broken("a malformed reply").into()),
            }
        })();
        // A submitted remove/mkdir/rmdir/rename may already be applied when
        // the reply is lost. Never surface those as a harmless local Cancel.
        // Staged file writes have a separate rollback/recovery contract.
        result.map_err(|e: SessionError| {
            if submitted && matches!(t, 13 | 14 | 15 | 18 | 200) && self.is_dead() {
                io::Error::other(format!(
                    "{}\n{e}",
                    crate::i18n::tr("err.sftp_commit_unknown")
                ))
                .into()
            } else {
                e
            }
        })
    }

    /// A request answered by a status: Ok for FX_OK.
    fn ok(&mut self, t: u8, body: &[u8]) -> Result<(), SessionError> {
        match self.call(t, body)? {
            Reply::Status(FX_OK, _) => Ok(()),
            Reply::Status(c, m) => Err(status_error(c, &m).into()),
            _ => Err(self.broken("an unexpected reply").into()),
        }
    }

    fn handle(&mut self, t: u8, body: &[u8]) -> Result<Vec<u8>, SessionError> {
        match self.call(t, body)? {
            Reply::Handle(h) => Ok(h),
            Reply::Status(c, m) => Err(status_error(c, &m).into()),
            _ => Err(self.broken("an unexpected reply").into()),
        }
    }

    /// The absolute form of `path` (`.` is the home folder).
    pub fn realpath(&mut self, path: &str) -> Result<String, SessionError> {
        match self.call(16, &string(path.as_bytes()))? {
            Reply::Name(v) => {
                match v.first().and_then(|(n, _)| std::str::from_utf8(n).ok()).and_then(clean_path)
                {
                    Some(p) if v.first().is_some_and(|(n, _)| n.starts_with(b"/")) => Ok(p),
                    _ => Err(self.broken("a path that is not absolute").into()),
                }
            }
            Reply::Status(c, m) => Err(status_error(c, &m).into()),
            _ => Err(self.broken("an unexpected reply").into()),
        }
    }

    /// What `path` is, following a link.
    pub fn stat(&mut self, path: &str) -> Result<Attrs, SessionError> {
        match self.call(17, &string(path.as_bytes()))? {
            Reply::Attrs(a) => Ok(a),
            Reply::Status(c, m) => Err(status_error(c, &m).into()),
            _ => Err(self.broken("an unexpected reply").into()),
        }
    }

    /// Opens folder `dir`; read it with `read_dir` until it returns None, then `close`.
    pub fn open_dir(&mut self, dir: &str) -> Result<Vec<u8>, SessionError> {
        self.handle(11, &string(dir.as_bytes()))
    }

    /// The next batch of a folder's entries, None at its end.
    pub fn read_dir(&mut self, h: &[u8]) -> Result<Option<Names>, SessionError> {
        match self.call(12, &string(h))? {
            Reply::Name(v) => Ok(Some(v)),
            Reply::Status(FX_EOF, _) => Ok(None),
            Reply::Status(c, m) => Err(status_error(c, &m).into()),
            _ => Err(self.broken("an unexpected reply").into()),
        }
    }

    pub fn close(&mut self, h: &[u8]) -> Result<(), SessionError> {
        self.ok(4, &string(h))
    }

    /// Opens `path` to read (`write` false) or to create or truncate and write.
    pub fn open(&mut self, path: &str, write: bool) -> Result<Vec<u8>, SessionError> {
        // READ, else WRITE | CREAT | TRUNC.
        self.open_flags(path, if write { 0x1A } else { 1 })
    }

    fn open_flags(&mut self, path: &str, flags: u32) -> Result<Vec<u8>, SessionError> {
        let mut body = string(path.as_bytes());
        body.extend_from_slice(&flags.to_be_bytes());
        body.extend_from_slice(&0u32.to_be_bytes());
        self.handle(3, &body)
    }

    /// Up to `CHUNK` bytes at `offset`; None at the end. More than asked, or nothing, ends the session.
    pub fn read(&mut self, h: &[u8], offset: u64) -> Result<Option<Vec<u8>>, SessionError> {
        let mut body = string(h);
        body.extend_from_slice(&offset.to_be_bytes());
        body.extend_from_slice(&CHUNK.to_be_bytes());
        match self.call(5, &body)? {
            Reply::Data(d) if d.is_empty() || d.len() > CHUNK as usize => {
                Err(self.broken("a read of the wrong size").into())
            }
            Reply::Data(d) => Ok(Some(d)),
            Reply::Status(FX_EOF, _) => Ok(None),
            Reply::Status(c, m) => Err(status_error(c, &m).into()),
            _ => Err(self.broken("an unexpected reply").into()),
        }
    }

    pub fn write(&mut self, h: &[u8], offset: u64, data: &[u8]) -> Result<(), SessionError> {
        let mut body = string(h);
        body.extend_from_slice(&offset.to_be_bytes());
        body.extend_from_slice(&string(data));
        self.ok(6, &body)
    }

    pub fn remove(&mut self, path: &str) -> Result<(), SessionError> {
        self.ok(13, &string(path.as_bytes()))
    }

    pub fn mkdir(&mut self, path: &str) -> Result<(), SessionError> {
        let mut body = string(path.as_bytes());
        body.extend_from_slice(&0u32.to_be_bytes());
        self.ok(14, &body)
    }

    pub fn rmdir(&mut self, path: &str) -> Result<(), SessionError> {
        self.ok(15, &string(path.as_bytes()))
    }

    pub fn rename(&mut self, from: &str, to: &str) -> Result<(), SessionError> {
        let mut body = string(from.as_bytes());
        body.extend_from_slice(&string(to.as_bytes()));
        self.ok(18, &body)
    }

    /// Renames `from` to `to`, replacing `to` in one step; None when the server does not offer that.
    fn rename_over(&mut self, from: &str, to: &str) -> Option<Result<(), SessionError>> {
        if !self.posix_rename {
            return None;
        }
        let mut body = string(b"posix-rename@openssh.com");
        body.extend_from_slice(&string(from.as_bytes()));
        body.extend_from_slice(&string(to.as_bytes()));
        Some(self.ok(200, &body))
    }

    /// What `path` itself is: a link is not followed.
    pub fn lstat(&mut self, path: &str) -> Result<Attrs, SessionError> {
        match self.call(7, &string(path.as_bytes()))? {
            Reply::Attrs(a) => Ok(a),
            Reply::Status(c, m) => Err(status_error(c, &m).into()),
            _ => Err(self.broken("an unexpected reply").into()),
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.kill();
    }
}

// ---- what rexplorer does with a session ----------------------------------------------------------------------------

/// One row of a remote folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub name: String,
    pub dir: bool,
    /// A symbolic link: shown as a link, never followed by a recursive copy or delete.
    pub link: bool,
    pub size: u64,
    /// Seconds since 1970, UTC.
    pub mtime: Option<u32>,
}

/// A folder's rows, and how many of its names were left out because Windows cannot use them.
#[derive(Debug, Default)]
pub struct Listing {
    pub entries: Vec<Entry>,
    pub hidden: usize,
    /// The folder has more than `MAX_ENTRIES` rows; the first ones are listed.
    pub truncated: bool,
}

/// Waits for the current request without aborting it when this caller is
/// cancelled. Each lease covers one request (or an explicitly indivisible
/// commit/rollback sequence); there is no blocking acquisition on the UI thread.
pub fn lease<'a>(
    s: &'a Mutex<Session>,
    stop: &dyn Fn() -> bool,
) -> Result<std::sync::MutexGuard<'a, Session>, SessionError> {
    acquire(s, stop, REQUEST_TIMEOUT)
}

fn acquire<'a>(
    s: &'a Mutex<Session>,
    stop: &dyn Fn() -> bool,
    timeout: Duration,
) -> Result<std::sync::MutexGuard<'a, Session>, SessionError> {
    let deadline = Deadline::new(timeout);
    loop {
        if stop() {
            return Err(cancelled().into());
        }
        let left = deadline.left();
        if left.is_zero() {
            // This caller never owned the session, so do not say it was closed.
            return Err(io::Error::from(io::ErrorKind::TimedOut).into());
        }
        match s.try_lock() {
            Ok(g) => return Ok(g),
            Err(std::sync::TryLockError::Poisoned(e)) => return Ok(e.into_inner()),
            Err(std::sync::TryLockError::WouldBlock) => {
                std::thread::sleep(left.min(Duration::from_millis(20)));
            }
        }
    }
}

#[cfg(test)]
fn locked(s: &Mutex<Session>) -> std::sync::MutexGuard<'_, Session> {
    s.lock().unwrap_or_else(|e| e.into_inner())
}

/// Cleanup gets its own bounded lease even after local cancellation, so it
/// may close our handle without interrupting another tab's pending request.
fn close_handle(s: &Mutex<Session>, h: &[u8]) -> Result<(), SessionError> {
    let mut g = lease(s, &|| false)?;
    if g.is_dead() {
        Err(fail(crate::i18n::tr("err.sftp_closed")).into())
    } else {
        g.close(h)
    }
}

/// The rows of folder `dir`. Every READDIR reply counts at least one toward `MAX_ENTRIES`, so a server that answers
/// with empty batches forever is cut off too; `stop` ends it between batches.
pub fn list(
    s: &Mutex<Session>,
    dir: &str,
    stop: &dyn Fn() -> bool,
) -> Result<Listing, SessionError> {
    let h = lease(s, stop)?.open_dir(dir)?;
    let mut out = Listing::default();
    let mut budget = MAX_ENTRIES;
    let read = (|| {
        loop {
            let batch = lease(s, stop)?.read_dir(&h)?;
            let Some(batch) = batch else { break };
            if stop() {
                return Err(cancelled().into());
            }
            budget = budget.saturating_sub(batch.len().max(1));
            for (raw, a) in batch {
                if raw == b"." || raw == b".." {
                    continue;
                }
                match usable_name(&raw) {
                    Some(n) if out.entries.len() < MAX_ENTRIES => out.entries.push(Entry {
                        name: n.to_string(),
                        dir: a.is_dir(),
                        link: a.is_link(),
                        size: a.size.unwrap_or(0),
                        mtime: a.mtime,
                    }),
                    Some(_) => out.truncated = true,
                    None => out.hidden += 1,
                }
            }
            if budget == 0 {
                out.truncated = true;
                break;
            }
        }
        Ok::<(), SessionError>(())
    })();
    let cleanup = close_handle(s, &h);
    if read.is_err()
        && let Err(e) = &cleanup
    {
        crate::crash::log(&format!(
            "sftp: directory handle cleanup failed ({:?})",
            e.kind()
        ));
    }
    read.and(cleanup).map(|_| out)
}

/// What a transfer reports and how it is stopped: `progress(bytes so far)`; `cancel` set ends it between chunks.
pub struct Progress<'a> {
    pub cancel: &'a AtomicBool,
    pub progress: &'a dyn Fn(u64),
}

fn cancelled() -> io::Error {
    io::Error::new(
        io::ErrorKind::Interrupted,
        crate::i18n::tr("err.sftp_cancelled"),
    )
}

/// Copies remote file `path` into `out`, at most `max` bytes (a server that sends more is cut off there). The
/// session is locked per chunk.
/// shortcut: one READ in flight at a time (about 32 KiB per round trip); a window of outstanding READs (16, ids kept
/// in a table) if transfers over slow links are too slow.
pub fn download(
    s: &Mutex<Session>,
    path: &str,
    out: &mut dyn Write,
    max: u64,
    p: &Progress,
) -> Result<u64, SessionError> {
    let stop = || p.cancel.load(Ordering::Relaxed);
    let h = lease(s, &stop)?.open(path, false)?;
    let mut done = 0u64;
    let r = (|| loop {
        if p.cancel.load(Ordering::Relaxed) {
            return Err(cancelled().into());
        }
        let Some(d) = lease(s, &stop)?.read(&h, done)? else {
            return Ok(done);
        };
        let next = done
            .checked_add(d.len() as u64)
            .filter(|&n| n <= max)
            .ok_or_else(|| fail(crate::i18n::tr("err.sftp_too_big")))?;
        out.write_all(&d)?;
        done = next;
        (p.progress)(done);
    })();
    let closed = close_handle(s, &h);
    if r.is_err()
        && let Err(e) = &closed
    {
        crate::crash::log(&format!(
            "sftp: download handle cleanup failed ({:?})",
            e.kind()
        ));
    }
    r.and_then(|n| closed.map(|_| n))
}

/// Copies `input` to remote file `path`, created or replaced. The session is locked per chunk.
pub fn upload(
    s: &Mutex<Session>,
    input: &mut dyn Read,
    path: &str,
    p: &Progress,
) -> Result<u64, SessionError> {
    let h = lease(s, &|| p.cancel.load(Ordering::Relaxed))?.open(path, true)?;
    write_handle(s, input, &h, p)
}

fn write_handle(
    s: &Mutex<Session>,
    input: &mut dyn Read,
    h: &[u8],
    p: &Progress,
) -> Result<u64, SessionError> {
    let mut done = 0u64;
    let mut buf = vec![0u8; CHUNK as usize];
    let r = (|| loop {
        if p.cancel.load(Ordering::Relaxed) {
            return Err(cancelled().into());
        }
        let n = input.read(&mut buf)?;
        if n == 0 {
            return Ok(done);
        }
        let next = done
            .checked_add(n as u64)
            .ok_or_else(|| fail(crate::i18n::tr("err.sftp_too_big")))?;
        lease(s, &|| p.cancel.load(Ordering::Relaxed))?.write(h, done, &buf[..n])?;
        done = next;
        (p.progress)(done);
    })();
    let closed = close_handle(s, h);
    if r.is_err()
        && let Err(e) = &closed
    {
        crate::crash::log(&format!(
            "sftp: upload handle cleanup failed ({:?})",
            e.kind()
        ));
    }
    r.and_then(|n| closed.map(|_| n))
}

/// Marks a downloaded file as from the Internet (Mark-of-the-Web), as a browser does: SmartScreen and Office's
/// Protected View then apply to it.
pub fn mark_from_internet(p: &Path) {
    let _ = std::fs::write(
        format!("{}:Zone.Identifier", p.display()),
        b"[ZoneTransfer]\r\nZoneId=3\r\n",
    );
}

/// Uploads `input` as `dir/name` through `.<name>.part-<pid>`, so a cut-short copy never has the real name. With
/// `replace`, the file there is replaced only once the new copy is whole, and the two are never both lost: in one step
/// where the server offers `posix-rename@openssh.com`; else the old file is renamed aside to `.<name>.old-<pid>`, the
/// new one takes the name and the old one is removed, or put back when the name could not be taken. When it cannot be
/// put back either, both copies stay and the error names them.
pub fn put_file(
    s: &Mutex<Session>,
    input: &mut dyn Read,
    dir: &str,
    name: &str,
    replace: bool,
    p: &Progress,
) -> Result<u64, SessionError> {
    let tag = std::process::id();
    let (part_name, old_name) = (format!(".{name}.part-{tag}"), format!(".{name}.old-{tag}"));
    let (remote, part, aside) = (join(dir, name), join(dir, &part_name), join(dir, &old_name));
    let mut keep_part = false;
    // WRITE | CREAT | EXCL. A failed open gives us no right to remove an earlier recovery file.
    let stop = || p.cancel.load(Ordering::Relaxed);
    let h = lease(s, &stop)?.open_flags(&part, 0x2A)?;
    let r = write_handle(s, input, &h, p).and_then(|n| {
        let mut g = lease(s, &stop)?;
        if !replace {
            return g.rename(&part, &remote).map(|_| n);
        }
        match g.rename_over(&part, &remote) {
            // Offered but answered as unsupported (a proxy in between): the steps below still work.
            Some(Err(e)) if e.kind() == io::ErrorKind::Unsupported => {}
            Some(r) => return r.map(|_| n),
            None => {}
        }
        // Both copies kept: said with their names (never as a Cancel, so it is always shown), and logged.
        let kept = |sure: bool| {
            crate::crash::log(&format!(
                "sftp: {dir}/{name} not replaced; copies kept under {name}, {old_name}, {part_name}"
            ));
            let key = if sure {
                "err.sftp_replace_kept"
            } else {
                "err.sftp_replace_unsure"
            };
            io::Error::other(crate::i18n::trf(
                key,
                &[("name", &name), ("old", &old_name), ("new", &part_name)],
            ))
        };
        match g.rename(&remote, &aside) {
            Ok(()) => {}
            // Gone since the listing: nothing to replace.
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                return g.rename(&part, &remote).map(|_| n);
            }
            // The session ended with the rename sent: the server may have carried it out.
            Err(_) if g.is_dead() => {
                keep_part = true;
                return Err(kept(false).into());
            }
            Err(e) => return Err(e),
        }
        if let Err(e) = g.rename(&part, &remote) {
            if g.rename(&aside, &remote).is_err() {
                keep_part = true;
                return Err(kept(!g.is_dead()).into());
            }
            return Err(e);
        }
        // Refused, the old copy stays under its aside name: nothing is lost.
        let _ = g.remove(&aside);
        Ok(n)
    });
    if r.is_err() && !keep_part {
        match lease(s, &|| false) {
            Ok(mut g) if !g.is_dead() => {
                if let Err(e) = g.remove(&part) {
                    crate::crash::log(&format!(
                        "sftp: staged upload cleanup failed ({:?})",
                        e.kind()
                    ));
                }
            }
            Err(e) => crate::crash::log(&format!(
                "sftp: staged upload cleanup not admitted ({:?})",
                e.kind()
            )),
            _ => {}
        }
    }
    r
}

/// Copies remote folder `dir` and everything below it into local folder `dest` (made if missing), each file marked as
/// from the Internet. Links are skipped, never followed; it stops `MAX_DEPTH` folders down. A name Windows cannot use,
/// or one that differs from another in the same folder only in case (Windows would write both into one file), is
/// left out and counted in `left_out`. Returns the bytes copied.
pub fn download_tree(
    s: &Mutex<Session>,
    dir: &str,
    dest: &Path,
    p: &Progress,
    depth: usize,
    left_out: &mut usize,
) -> Result<u64, SessionError> {
    if depth > MAX_DEPTH {
        return Err(fail(crate::i18n::tr("err.sftp_too_deep")).into());
    }
    std::fs::create_dir_all(dest)?;
    let l = list(s, dir, &|| p.cancel.load(Ordering::Relaxed))?;
    if l.truncated {
        return Err(fail(crate::i18n::tr("err.sftp_truncated")).into());
    }
    *left_out += l.hidden;
    let mut total = 0;
    let mut seen = std::collections::HashSet::new();
    for e in l.entries {
        let (from, to) = (join(dir, &e.name), dest.join(&e.name));
        if e.link {
            *left_out += 1;
            continue;
        }
        if !seen.insert(e.name.to_lowercase()) {
            *left_out += 1;
            continue;
        }
        total += if e.dir {
            download_tree(s, &from, &to, p, depth + 1, left_out)?
        } else {
            let base = total;
            // Never over a file that is there. The folder is new, so one that is there is a name the disk joins with
            // one just written (its short 8.3 name, say): left out and counted, as a name differing only in case is.
            let mut f = match std::fs::File::create_new(&to) {
                Ok(f) => f,
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                    *left_out += 1;
                    continue;
                }
                Err(e) => return Err(e.into()),
            };
            let n = download(
                s,
                &from,
                &mut f,
                u64::MAX,
                &Progress {
                    cancel: p.cancel,
                    progress: &|n| (p.progress)(base + n),
                },
            )?;
            drop(f);
            mark_from_internet(&to);
            n
        };
    }
    Ok(total)
}

/// Removes remote `path`: a file or link itself, or a folder after everything in it. Whether it is a folder comes from
/// the listing and is checked with LSTAT before going into it: a link is removed itself, never followed.
pub fn remove_tree(
    s: &Mutex<Session>,
    path: &str,
    dir: bool,
    cancel: &AtomicBool,
    depth: usize,
) -> Result<(), SessionError> {
    if cancel.load(Ordering::Relaxed) {
        return Err(cancelled().into());
    }
    let stop = || cancel.load(Ordering::Relaxed);
    if !dir || !lease(s, &stop)?.lstat(path)?.is_dir() {
        return lease(s, &stop)?.remove(path);
    }
    if depth > MAX_DEPTH {
        return Err(fail(crate::i18n::tr("err.sftp_too_deep")).into());
    }
    let l = list(s, path, &|| cancel.load(Ordering::Relaxed))?;
    if l.hidden > 0 || l.truncated {
        // Names rexplorer does not show would be left behind, and the folder could not be removed.
        return Err(fail(crate::i18n::tr("err.sftp_delete_hidden")).into());
    }
    for e in l.entries {
        remove_tree(s, &join(path, &e.name), e.dir && !e.link, cancel, depth + 1)?;
    }
    lease(s, &stop)?.rmdir(path)
}

// ---- ssh.exe ------------------------------------------------------------------------------------------------------

/// Windows' own ssh.exe, by its absolute path under the system folder: a planted ssh.exe in the current folder or on
/// PATH is never used.
pub fn ssh_path() -> PathBuf {
    use windows::Win32::System::SystemInformation::GetSystemDirectoryW;
    let mut buf = [0u16; 260];
    let n = unsafe { GetSystemDirectoryW(Some(&mut buf)) } as usize;
    let sys = if n > 0 && n < buf.len() {
        String::from_utf16_lossy(&buf[..n])
    } else {
        r"C:\Windows\System32".into()
    };
    Path::new(&sys).join("OpenSSH").join("ssh.exe")
}

/// Whether Windows' optional feature "OpenSSH Client" is there.
pub fn available() -> bool {
    ssh_path().is_file()
}

/// A file for ssh's file options: quoted (the list is split on blanks), `%` doubled (it starts a token there), `/` for
/// `\` (ssh's word splitting reads `\\` as `\`, which would turn a share's `\\srv\x` into `\srv\x` on the current drive).
fn ssh_file(p: &Path) -> String {
    format!(
        "\"{}\"",
        p.display().to_string().replace('%', "%%").replace('\\', "/")
    )
}

/// ssh's arguments for `a`. The host comes after `--`, so it can never be read as an option; the user and the port go
/// as `-l` and `-p` values, checked by `Address::parse`. ssh checks the host key itself against rexplorer's own
/// known_hosts (`own_hosts`, listed first, where a first-connection key is written once the user trusts it) and the
/// user's, and asks before trusting a new one; a changed key it refuses with no question.
pub fn ssh_args(a: &Address, own_hosts: &Path) -> Vec<String> {
    let mut v: Vec<String> = vec!["-s".into()];
    if !a.user.is_empty() {
        v.extend(["-l".into(), a.user.clone()]);
    }
    v.extend(["-p".into(), a.port.to_string()]);
    for o in [
        "StrictHostKeyChecking=ask".to_string(),
        // The host-key question always says SHA256 (a `FingerprintHash md5` in the user's config would make it MD5).
        "FingerprintHash=sha256".into(),
        format!(
            "UserKnownHostsFile={} {}",
            ssh_file(own_hosts),
            "~/.ssh/known_hosts"
        ),
        "BatchMode=no".into(),
        // One try: Cancel answers with nothing, and a second prompt would only ask again.
        "NumberOfPasswordPrompts=1".into(),
        "ConnectTimeout=15".into(),
        "ServerAliveInterval=15".into(),
        "ServerAliveCountMax=3".into(),
    ] {
        v.extend(["-o".into(), o]);
    }
    v.extend(["--".into(), a.host.clone(), "sftp".into()]);
    v
}

/// rexplorer's own known_hosts, beside settings.ini: `%APPDATA%\rexplorer\known_hosts`.
pub fn known_hosts(settings_dir: &Path) -> PathBuf {
    settings_dir.join("known_hosts")
}

/// The command that starts ssh for `a`: no console window, its questions and password prompts to `askpass` (this
/// exe), whose mode the child's environment alone selects. `owner` is the window the prompts sit over.
pub fn ssh_command(a: &Address, own_hosts: &Path, askpass: &Path, owner: isize) -> Command {
    use std::os::windows::process::CommandExt;
    let mut c = Command::new(ssh_path());
    for arg in ssh_args(a, own_hosts) {
        c.raw_arg(crate::crash::quote_arg(&arg));
    }
    // DISPLAY: older builds ask through SSH_ASKPASS only with it. `start_in_job` starts it without a console.
    c.env("SSH_ASKPASS", askpass)
        .env("SSH_ASKPASS_REQUIRE", "force")
        .env("DISPLAY", "rexplorer")
        .env(ASKPASS_ENV, "1")
        .env(OWNER_ENV, owner.to_string());
    c
}

/// Starts ssh for `a` and SFTP over it.
pub fn connect(
    a: &Address,
    own_hosts: &Path,
    askpass: &Path,
    owner: isize,
    stop: &dyn Fn() -> bool,
) -> Result<Session, SessionError> {
    if !available() {
        return Err(
            io::Error::new(io::ErrorKind::NotFound, crate::i18n::tr("err.sftp_no_ssh")).into(),
        );
    }
    if let Some(dir) = own_hosts.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    // ssh, not this process, starts the askpass prompt: let it come to the front.
    unsafe {
        use windows::Win32::UI::WindowsAndMessaging::{ASFW_ANY, AllowSetForegroundWindow};
        let _ = AllowSetForegroundWindow(ASFW_ANY);
    }
    let t = Transport::spawn(&mut ssh_command(a, own_hosts, askpass, owner))?;
    Session::start(t, LOGIN_TIMEOUT, stop)
}

// ---- askpass ------------------------------------------------------------------------------------------------------

/// Set (to 1) only in the environment of the ssh child: ssh's askpass program, this exe, then asks and answers.
pub const ASKPASS_ENV: &str = "REXPLORER_ASKPASS";
/// The window handle the askpass prompt sits over, in decimal.
pub const OWNER_ENV: &str = "REXPLORER_ASKPASS_OWNER";

/// What ssh asks its askpass program.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Prompt {
    /// A host key not known yet: the host as ssh names it, the key type and its SHA-256 fingerprint. `other_known`:
    /// a key of another type is already known for this host, so this one may be a man in the middle's.
    HostKey {
        host: String,
        kind: String,
        fingerprint: String,
        other_known: bool,
    },
    /// `user@host's password:`
    Password(String),
    /// `Enter passphrase for key '<file>':`
    Passphrase(String),
    /// A yes/no question that is not the known host key one, line by line, escaped and each line cut short.
    Question(String),
    /// Anything else (keyboard-interactive text, which comes from the server), escaped and cut short.
    Other(String),
}

/// Reads ssh's prompt (OpenSSH for Windows 9.5's texts).
pub fn classify(prompt: &str) -> Prompt {
    let lines: Vec<&str> = prompt.lines().collect();
    let end = prompt.trim_end();
    if end.ends_with("(yes/no/[fingerprint])?")
        || end.ends_with("(yes/no)?")
        || end.ends_with("(yes/no):")
    {
        let host = lines
            .first()
            .and_then(|l| l.strip_prefix("The authenticity of host '"))
            .and_then(|l| l.split_once("' can't be established"))
            .map(|(h, _)| h);
        let key = lines
            .iter()
            .find_map(|l| l.split_once(" key fingerprint is "))
            .and_then(|(k, f)| Some((k, f.strip_suffix('.')?)));
        if let (Some(host), Some((kind, fp))) = (host, key)
            && fp.starts_with("SHA256:")
        {
            let host = host.split(" (").next().unwrap_or(host);
            let other_known = lines
                .iter()
                .skip(1)
                .any(|l| l.starts_with("but keys of different type are already known"));
            return Prompt::HostKey {
                host: shown_text(host, 300),
                kind: shown_text(kind, 40),
                fingerprint: shown_text(fp, 100),
                other_known,
            };
        }
        // Each line cut on its own: a long host name loses its end, never the fingerprint, a warning or the question.
        return Prompt::Question(
            lines.iter().take(12).map(|l| shown_text(l, 120)).collect::<Vec<_>>().join("\n"),
        );
    }
    if lines.len() == 1 {
        if let Some(key) = end
            .strip_prefix("Enter passphrase for key '")
            .and_then(|k| k.strip_suffix("':"))
        {
            return Prompt::Passphrase(shown_text(key, 300));
        }
        if let Some(who) = end.strip_suffix("'s password:") {
            return Prompt::Password(shown_text(who, 300));
        }
    }
    Prompt::Other(shown_text(end, 300))
}

/// Writes the answer and a line end to stdout (ssh's pipe), unbuffered, then zeroes the bytes.
pub fn answer(mut text: Vec<u8>) {
    text.push(b'\n');
    let mut out = io::stdout().lock();
    let _ = out.write_all(&text).and_then(|_| out.flush());
    for b in text.iter_mut() {
        // Volatile, so the compiler cannot drop the writes to memory about to be freed.
        unsafe { std::ptr::write_volatile(b, 0) };
    }
}

#[cfg(test)]
#[path = "sftp_tests.rs"]
mod tests;

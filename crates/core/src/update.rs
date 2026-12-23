//! The opt-in update notice (Folder options, or the question `--install` asks; `check_updates=true`, off by default).
//!
//! The check: at most once a day, one HTTPS GET to `api.github.com/repos/CodingDiego/rexplorer/releases/latest` with
//! User-Agent `rexplorer/<version>`, no cookies, no credentials, no ids. It follows no redirect, reads at most
//! `MAX_BODY` bytes, takes only the release's version from the answer, and every failure is silent.
//!
//! "Update now", only on a click on the notice of the installed copy: two HTTPS GETs to
//! `github.com/CodingDiego/rexplorer/releases/download/v<version>/`, `SHA256SUMS.txt` (at most `MAX_SUMS` bytes)
//! and this build's `rexplorer-<version>-<x64|arm64>.exe` (at most `MAX_EXE`). The path is built from the checked
//! version's numbers; redirects (to GitHub's asset host) are followed over HTTPS only, cookies and authentication stay
//! off. The exe must be listed exactly once in SHA256SUMS.txt with its SHA-256 (BCrypt) and be an exe for this
//! machine, then it runs as `--install --quiet` from a new folder inside the install folder (only this user can write
//! there, unlike a shared %TEMP%), which replaces the installed copy. Each GET ends after `DEADLINE`, the wait for the
//! installer after `INSTALL_WAIT`. The files are not code-signed: the hash only ties the exe to the release's own list.

use std::ffi::c_void;
use std::path::Path;
use std::time::{Duration, Instant, SystemTime};

/// Distribution gate: Filebox is a downstream product. Until its own
/// release/signing authority is established, never offer to install the
/// upstream binary over Filebox. Keep tested upstream mechanics dormant.
pub const FILEBOX_UPDATES_ENABLED: bool = false;

/// What the notice opens: a fixed page, never a URL taken from the response.
pub const RELEASE_PAGE: &str = "https://github.com/CodingDiego/rexplorer/releases/latest";
const HOST: &str = "api.github.com";
const PATH: &str = "/repos/CodingDiego/rexplorer/releases/latest";
const MAX_BODY: usize = 1 << 20;
/// Where "Update now" downloads a release's files: `https://github.com<RELEASES>/v<version>/<file>`.
const DOWNLOAD_HOST: &str = "github.com";
const RELEASES: &str = "/CodingDiego/rexplorer/releases/download";
const SUMS: &str = "SHA256SUMS.txt";
/// The prefix of `run_installer`'s folder: `rexplorer-update-<pid>-<hex>` in the install folder.
pub const UPDATE_DIR: &str = "rexplorer-update-";
pub const MAX_SUMS: usize = 64 << 10;
pub const MAX_EXE: usize = 64 << 20;
/// A whole GET, however slowly the bytes trickle in.
const DEADLINE: Duration = Duration::from_secs(10 * 60);
/// The installer's run, in ms: past it the notice says it failed (the installer may still finish).
const INSTALL_WAIT: u32 = 5 * 60 * 1000;
/// This build's architecture: its name in a release's files and its PE Machine.
const ARCH: (&str, u16) = if cfg!(target_arch = "aarch64") {
    ("arm64", 0xAA64)
} else {
    ("x64", 0x8664)
};
const DAY: Duration = Duration::from_secs(24 * 60 * 60);
/// In the settings folder: the last check's time (its mtime) and the version it found.
const STAMP: &str = "update-check.txt";

/// `1.2.3`, `v1.2.3` or `1.2` (missing parts are 0). Pre-releases, build metadata and anything else are None.
pub fn parse_version(s: &str) -> Option<[u32; 3]> {
    let parts: Vec<&str> = s.strip_prefix('v').unwrap_or(s).split('.').collect();
    if parts.len() > 3 {
        return None;
    }
    let mut v = [0; 3];
    for (slot, p) in v.iter_mut().zip(&parts) {
        // u32's parser takes a leading '+'; a tag does not.
        if p.is_empty() || !p.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        *slot = p.parse().ok()?;
    }
    Some(v)
}

fn format(v: [u32; 3]) -> String {
    format!("{}.{}.{}", v[0], v[1], v[2])
}

/// The `tag_name` of a GitHub "latest release" JSON body, as a version.
pub fn parse_latest(body: &[u8]) -> Option<[u32; 3]> {
    let text = String::from_utf8_lossy(body);
    // A quote inside a JSON string is escaped, so this only matches a key.
    let rest = &text[text.find("\"tag_name\"")? + "\"tag_name\"".len()..];
    let rest = rest.trim_start().strip_prefix(':')?.trim_start().strip_prefix('"')?;
    parse_version(&rest[..rest.find('"')?])
}

/// Any bytes as a release answer or a version: no panic, and what parses reads back through its own text.
#[cfg(any(test, fuzzing))]
pub fn fuzz_check(body: &[u8]) {
    if let Some(v) = parse_latest(body) {
        assert_eq!(parse_version(&format(v)), Some(v), "{body:?}");
    }
    let text = String::from_utf8_lossy(body);
    assert!(
        parse_version(&text).is_none_or(|v| parse_version(&format(v)) == Some(v)),
        "{body:?}"
    );
    let _ = newer([u32::MAX; 3], &text);
    // The same bytes as a release's SHA256SUMS.txt and as a downloaded exe.
    if sum_of(body, "rexplorer-1.0.0-x64.exe").is_ok() {
        assert!(text.contains("rexplorer-1.0.0-x64.exe"), "{body:?}");
    }
    let _ = is_exe_for(body, ARCH.1);
}

/// One dot-separated part of a pre-release (`rc`, `1`): numbers before words, numbers by value (SemVer).
#[derive(PartialEq, Eq, PartialOrd, Ord, Debug)]
enum Pre {
    Num(u64),
    Word(String),
}

/// This build's version, a pre-release too, in SemVer order: 0.2.0 < 1.0.0-rc.1 < 1.0.0-rc.2 < 1.0.0. Field order is
/// the comparison order.
#[derive(PartialEq, Eq, PartialOrd, Ord, Debug)]
struct Current {
    core: [u32; 3],
    release: bool,
    pre: Vec<Pre>,
}

fn parse_current(s: &str) -> Option<Current> {
    let s = s.split_once('+').map_or(s, |(v, _)| v);
    let (core, pre) = s.split_once('-').map_or((s, None), |(c, p)| (c, Some(p)));
    let pre = match pre {
        None => Vec::new(),
        Some(p) => p
            .split('.')
            .map(|id| match id.parse::<u64>() {
                Ok(n) if id.bytes().all(|b| b.is_ascii_digit()) => Some(Pre::Num(n)),
                _ if !id.is_empty()
                    && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') =>
                {
                    Some(Pre::Word(id.to_string()))
                }
                _ => None,
            })
            .collect::<Option<_>>()?,
    };
    Some(Current {
        core: parse_version(core)?,
        release: pre.is_empty(),
        pre,
    })
}

/// `latest` (a release, never a pre-release) as text when it is newer than `current`.
fn newer(latest: [u32; 3], current: &str) -> Option<String> {
    (Current {
        core: latest,
        release: true,
        pre: Vec::new(),
    } > parse_current(current)?)
    .then(|| format(latest))
}

/// Whether release `version` is newer than `installed` (pre-releases included); None when either is no version.
pub fn is_newer(version: &str, installed: &str) -> Option<bool> {
    Some(
        Current {
            core: parse_version(version)?,
            release: true,
            pre: Vec::new(),
        } > parse_current(installed)?,
    )
}

/// Checked under a day ago; a stamp from the future (the clock moved back) is stale.
fn fresh(checked: SystemTime, now: SystemTime) -> bool {
    now.duration_since(checked).is_ok_and(|d| d < DAY)
}

/// The release newer than `current`, if any: the last check's answer while it is under a day old, else asked now.
/// Blocks on the network: call it on a worker thread.
pub fn check(dir: &Path, current: &str) -> Option<String> {
    let stamp = dir.join(STAMP);
    let checked = std::fs::metadata(&stamp).and_then(|m| m.modified());
    let latest = if checked.is_ok_and(|t| fresh(t, SystemTime::now())) {
        parse_version(std::fs::read_to_string(&stamp).ok()?.trim())?
    } else {
        // Stamped before asking, so a failed check also waits a day; no stamp, no request.
        std::fs::write(&stamp, "").ok()?;
        let v = parse_latest(&get(HOST, PATH, MAX_BODY, false).ok()?)?;
        let _ = std::fs::write(&stamp, format(v));
        v
    };
    newer(latest, current)
}

/// What `--install` does with the profile's `check_updates`.
#[derive(Debug, PartialEq, Eq)]
pub enum Setup {
    /// A new install with someone there: ask, "no" by default.
    Ask,
    /// `--check-updates` / `--no-check-updates` answered.
    Set(bool),
    /// `--quiet` (Update now's own install too), or an update of an installed copy: the setting stays as it is.
    Keep,
}

pub fn setup(switch: Option<bool>, quiet: bool, installed: bool) -> Setup {
    match switch {
        Some(on) => Setup::Set(on),
        None if quiet || installed => Setup::Keep,
        None => Setup::Ask,
    }
}

/// Why "Update now" did not finish. Before `Install` nothing ran; after it, what the installer did is not known.
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum Failure {
    /// The release has no bare exe for this build (404, or not in its SHA256SUMS.txt): releases up to 1.1.0.
    NotPublished,
    /// No answer, another status, or a body over its cap.
    Download,
    /// SHA256SUMS.txt is malformed or lists the exe twice, the hash differs, or the file is no exe for this machine.
    Verify,
    /// The downloaded installer could not be written or started, reported an error, or did not end in time.
    Install,
}

/// This build's bare exe in a release: `rexplorer-1.2.3-x64.exe`.
pub fn asset_name(v: [u32; 3]) -> String {
    format!("rexplorer-{}-{}.exe", format(v), ARCH.0)
}

/// A release file's path on `DOWNLOAD_HOST`, from the version's numbers only.
fn release_path(v: [u32; 3], file: &str) -> String {
    format!("{RELEASES}/v{}/{file}", format(v))
}

/// Downloads release `version` (as `check` returned it), checks it and installs it over the installed copy:
/// `fetch(path, cap)` gets SHA256SUMS.txt, then this build's exe, which runs as `--install --quiet` from a new folder
/// in the install folder. `download` is the real `fetch`; tests pass local bytes. Blocks: call it on a worker thread.
pub fn install_release(
    version: &str,
    fetch: impl Fn(&str, usize) -> Result<Vec<u8>, Failure>,
) -> Result<(), Failure> {
    let v = parse_version(version).ok_or(Failure::Verify)?;
    let name = asset_name(v);
    let capped = |b: Vec<u8>, cap: usize| {
        if b.len() > cap {
            Err(Failure::Download)
        } else {
            Ok(b)
        }
    };
    let sums = capped(fetch(&release_path(v, SUMS), MAX_SUMS)?, MAX_SUMS)?;
    let want = sum_of(&sums, &name)?;
    let exe = capped(fetch(&release_path(v, &name), MAX_EXE)?, MAX_EXE)?;
    if sha256(&exe) != Some(want) || !is_exe_for(&exe, ARCH.1) {
        return Err(Failure::Verify);
    }
    // Installed another way while the question was open or the download ran: never an older version over a newer one.
    if crate::install::installed_version(&crate::install::reg_base())
        .and_then(|have| is_newer(version, &have))
        == Some(false)
    {
        return Ok(());
    }
    run_installer(&exe, &want)
}

/// The real `fetch` of `install_release`: a GET on github.com that follows its redirect to the asset host, HTTPS only.
pub fn download(path: &str, cap: usize) -> Result<Vec<u8>, Failure> {
    get(DOWNLOAD_HOST, path, cap, true)
}

/// The SHA-256 that SHA256SUMS.txt gives for `name`. Every line must be `<64 hex digits><spaces>[*]<file>` (LF or
/// CRLF), no file listed twice; otherwise, or if any line is malformed, the whole list is refused (`Verify`). A file
/// not listed is `NotPublished`; a name with a folder (`rexplorer-1.0.0-x64/rexplorer.exe`) never matches a bare one.
fn sum_of(sums: &[u8], name: &str) -> Result<[u8; 32], Failure> {
    let text = std::str::from_utf8(sums).map_err(|_| Failure::Verify)?;
    let mut seen: Vec<(&str, [u8; 32])> = Vec::new();
    for line in text.strip_suffix('\n').unwrap_or(text).split('\n') {
        let (hash, file) =
            sum_line(line.strip_suffix('\r').unwrap_or(line)).ok_or(Failure::Verify)?;
        if seen.iter().any(|(f, _)| *f == file) {
            return Err(Failure::Verify);
        }
        seen.push((file, hash));
    }
    seen.iter()
        .find(|(f, _)| *f == name)
        .map(|(_, h)| *h)
        .ok_or(Failure::NotPublished)
}

fn sum_line(line: &str) -> Option<([u8; 32], &str)> {
    // from_str_radix takes a leading '+': only hex digits get that far.
    let hex = line.get(..64).filter(|h| h.bytes().all(|b| b.is_ascii_hexdigit()))?;
    let rest = &line[64..];
    let file = rest.trim_start_matches([' ', '\t']);
    let file = file.strip_prefix('*').unwrap_or(file);
    if file.len() == rest.len()
        || file.is_empty()
        || file.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return None;
    }
    let mut hash = [0u8; 32];
    for (i, b) in hash.iter_mut().enumerate() {
        *b = u8::from_str_radix(&hex[2 * i..2 * i + 2], 16).ok()?;
    }
    Some((hash, file))
}

/// SHA-256 by Windows' own BCrypt.
pub fn sha256(bytes: &[u8]) -> Option<[u8; 32]> {
    use windows::Win32::Security::Cryptography::{BCRYPT_SHA256_ALG_HANDLE, BCryptHash};
    let mut out = [0u8; 32];
    unsafe { BCryptHash(BCRYPT_SHA256_ALG_HANDLE, None, bytes, &mut out) }
        .is_ok()
        .then_some(out)
}

/// A PE exe, not a DLL, whose Machine is `machine`.
fn is_exe_for(b: &[u8], machine: u16) -> bool {
    let u16_at = |i: usize| b.get(i..i + 2).map(|s| u16::from_le_bytes([s[0], s[1]]));
    let Some(pe) = b.get(0x3c..0x40).map(|s| u32::from_le_bytes([s[0], s[1], s[2], s[3]]) as usize)
    else {
        return false;
    };
    // Characteristics: IMAGE_FILE_EXECUTABLE_IMAGE set, IMAGE_FILE_DLL clear.
    b.starts_with(b"MZ")
        && b.get(pe..pe + 4) == Some(b"PE\0\0")
        && u16_at(pe + 4) == Some(machine)
        && u16_at(pe + 22).is_some_and(|c| c & 0x0002 != 0 && c & 0x2000 == 0)
}

/// Writes the checked exe into a new folder in the install folder, runs it as `--install --quiet` from there, waits,
/// and deletes the folder. No install folder (uninstalled since), no run.
fn run_installer(exe: &[u8], hash: &[u8; 32]) -> Result<(), Failure> {
    let nanos = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    // The pid lets `install::cleanup_old` sweep the folder of a rexplorer that died mid-update.
    let dir =
        crate::install::default_dir().join(format!("{UPDATE_DIR}{}-{nanos:x}", std::process::id()));
    // create_dir, not create_dir_all: a folder that is already there is not ours.
    std::fs::create_dir(&dir).map_err(|_| Failure::Install)?;
    let r = run_from(&dir.join("rexplorer.exe"), exe, hash);
    let _ = std::fs::remove_dir_all(&dir);
    r
}

fn run_from(path: &Path, exe: &[u8], hash: &[u8; 32]) -> Result<(), Failure> {
    use std::io::{Read, Write};
    use std::os::windows::fs::OpenOptionsExt;

    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::Storage::FileSystem::FILE_SHARE_READ;
    use windows::Win32::System::Threading::*;
    use windows::core::{HSTRING, PWSTR};

    let written = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .and_then(|mut f| f.write_all(exe));
    written.map_err(|_| Failure::Install)?;
    // Held open with writes and deletes denied until the installer exits, and hashed again through this handle:
    // what runs is what was checked.
    let mut held = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ.0)
        .open(path)
        .map_err(|_| Failure::Install)?;
    let mut again = Vec::with_capacity(exe.len());
    held.read_to_end(&mut again).map_err(|_| Failure::Install)?;
    if sha256(&again) != Some(*hash) {
        return Err(Failure::Verify);
    }
    let app = HSTRING::from(path.as_os_str());
    // Its own folder as the working directory too, not rexplorer's.
    let cwd = HSTRING::from(path.parent().unwrap_or(path).as_os_str());
    let mut line: Vec<u16> = format!("\"{}\" --install --quiet", path.display())
        .encode_utf16()
        .chain(Some(0))
        .collect();
    let si = STARTUPINFOW {
        cb: size_of::<STARTUPINFOW>() as u32,
        ..Default::default()
    };
    let mut pi = PROCESS_INFORMATION::default();
    let mut code = 1u32;
    unsafe {
        CreateProcessW(
            &app,
            Some(PWSTR(line.as_mut_ptr())),
            None,
            None,
            false,
            PROCESS_CREATION_FLAGS(0),
            None,
            &cwd,
            &si,
            &mut pi,
        )
        .map_err(|_| Failure::Install)?;
        let _ = CloseHandle(pi.hThread);
        // Still running at the limit: its exit code is STILL_ACTIVE, an Install failure.
        WaitForSingleObject(pi.hProcess, INSTALL_WAIT);
        let _ = GetExitCodeProcess(pi.hProcess, &mut code);
        let _ = CloseHandle(pi.hProcess);
    }
    drop(held);
    if code == 0 {
        Ok(())
    } else {
        Err(Failure::Install)
    }
}

/// Reads to the end through `read` (bytes read into the buffer, 0 at the end, None on an error); None past `cap`
/// bytes or once `until` has passed: a longer or slower body is a failure, never cut short.
fn read_capped(
    mut read: impl FnMut(&mut [u8]) -> Option<usize>,
    cap: usize,
    until: Instant,
) -> Option<Vec<u8>> {
    let (mut body, mut buf) = (Vec::new(), vec![0u8; 64 << 10]);
    loop {
        if Instant::now() >= until {
            return None;
        }
        let n = read(&mut buf)?;
        if n == 0 {
            return Some(body);
        }
        if body.len() + n > cap {
            return None;
        }
        body.extend_from_slice(buf.get(..n)?);
    }
}

/// One HTTPS GET: the body of a 200 answer, at most `cap` bytes, within `DEADLINE`. `redirects`: follow them, but
/// never to plain HTTP.
fn get(host: &str, path: &str, cap: usize, redirects: bool) -> Result<Vec<u8>, Failure> {
    let until = Instant::now() + DEADLINE;
    use windows::Win32::Networking::WinHttp::*;
    use windows::core::{HSTRING, PCWSTR, w};

    struct Handle(*mut c_void);
    impl Drop for Handle {
        fn drop(&mut self) {
            unsafe {
                let _ = WinHttpCloseHandle(self.0);
            }
        }
    }
    let handle = |h: *mut c_void| (!h.is_null()).then_some(Handle(h)).ok_or(Failure::Download);
    let ok = |r: windows::core::Result<()>| r.map_err(|_| Failure::Download);
    let policy = if redirects {
        WINHTTP_OPTION_REDIRECT_POLICY_DISALLOW_HTTPS_TO_HTTP
    } else {
        WINHTTP_OPTION_REDIRECT_POLICY_NEVER
    };
    unsafe {
        let agent = HSTRING::from(format!("rexplorer/{}", env!("CARGO_PKG_VERSION")));
        let session = handle(WinHttpOpen(
            &agent,
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            PCWSTR::null(),
            PCWSTR::null(),
            0,
        ))?;
        ok(WinHttpSetTimeouts(
            session.0, 10_000, 10_000, 10_000, 10_000,
        ))?;
        let connect = handle(WinHttpConnect(
            session.0,
            &HSTRING::from(host),
            INTERNET_DEFAULT_HTTPS_PORT,
            0,
        ))?;
        let request = handle(WinHttpOpenRequest(
            connect.0,
            w!("GET"),
            &HSTRING::from(path),
            PCWSTR::null(),
            PCWSTR::null(),
            std::ptr::null(),
            WINHTTP_FLAG_SECURE,
        ))?;
        let r = Some(request.0.cast_const());
        ok(WinHttpSetOption(
            r,
            WINHTTP_OPTION_REDIRECT_POLICY,
            Some(&policy.to_ne_bytes()),
        ))?;
        ok(WinHttpSetOption(
            r,
            WINHTTP_OPTION_DISABLE_FEATURE,
            Some(&(WINHTTP_DISABLE_COOKIES | WINHTTP_DISABLE_AUTHENTICATION).to_ne_bytes()),
        ))?;
        ok(WinHttpSendRequest(request.0, None, None, 0, 0, 0))?;
        ok(WinHttpReceiveResponse(request.0, std::ptr::null_mut()))?;
        let (mut status, mut len) = (0u32, 4u32);
        let flags = WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER;
        ok(WinHttpQueryHeaders(
            request.0,
            flags,
            PCWSTR::null(),
            Some(&mut status as *mut u32 as *mut c_void),
            &mut len,
            std::ptr::null_mut(),
        ))?;
        match status {
            200 => {}
            404 => return Err(Failure::NotPublished),
            _ => return Err(Failure::Download),
        }
        let read = |buf: &mut [u8]| {
            let mut n = 0u32;
            WinHttpReadData(request.0, buf.as_mut_ptr().cast(), buf.len() as u32, &mut n)
                .ok()
                .map(|_| n as usize)
        };
        read_capped(read, cap, until).ok_or(Failure::Download)
    }
}

#[cfg(test)]
#[path = "update_tests.rs"]
mod tests;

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
mod tests {
    use super::*;

    #[test]
    fn versions() {
        assert_eq!(parse_version("1.2.3"), Some([1, 2, 3]));
        assert_eq!(parse_version("v0.10.0"), Some([0, 10, 0]));
        assert_eq!(parse_version("2"), Some([2, 0, 0]));
        for bad in [
            "",
            "v",
            ".",
            "1..2",
            "1.2.3.4",
            "1.2.3-rc1",
            "1.2.3+b",
            "+1.2.3",
            "-1.0.0",
            " 1.2.3",
            "1.2.x",
            "V1.2.3",
            "99999999999.0.0",
            "1.\u{661}.0",
        ] {
            assert_eq!(parse_version(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn only_a_newer_version_counts() {
        assert_eq!(newer([0, 1, 5], "0.1.4"), Some("0.1.5".into()));
        assert_eq!(newer([1, 0, 0], "0.9.9"), Some("1.0.0".into()));
        assert_eq!(newer([0, 2, 0], "0.10.0"), None, "numeric, not text, order");
        assert_eq!(newer([0, 1, 4], "0.1.4"), None);
        assert_eq!(newer([0, 1, 3], "0.1.4"), None);
        assert_eq!(newer([9, 9, 9], "junk"), None);
        // A release candidate is told about its release, not about older ones.
        assert_eq!(newer([1, 0, 0], "1.0.0-rc.1"), Some("1.0.0".into()));
        assert_eq!(newer([0, 2, 0], "1.0.0-rc.1"), None);
        assert_eq!(newer([1, 0, 0], "1.0.0"), None);
    }

    #[test]
    fn pre_releases_order_as_semver() {
        let v = |s| parse_current(s).unwrap_or_else(|| panic!("{s}"));
        let order = [
            "0.2.0",
            "1.0.0-alpha",
            "1.0.0-alpha.1",
            "1.0.0-rc.1",
            "1.0.0-rc.2",
            "1.0.0-rc.10",
            "1.0.0",
            "1.0.1-rc.1",
            "1.0.1",
        ];
        for w in order.windows(2) {
            assert!(v(w[0]) < v(w[1]), "{} < {}", w[0], w[1]);
        }
        assert_eq!(
            v("1.0.0+build.5"),
            v("1.0.0"),
            "build metadata does not count"
        );
        assert!(
            parse_current(env!("CARGO_PKG_VERSION")).is_some(),
            "this build's own version parses"
        );
        for bad in ["1.0.0-", "1.0.0-rc..1", "1.0.0-rc!", "-rc.1", "1.0.x-rc.1"] {
            assert_eq!(parse_current(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn latest_release_bodies() {
        assert_eq!(
            parse_latest(br#"{"url":"x","tag_name": "v1.2.3","name":"1.2.3"}"#),
            Some([1, 2, 3])
        );
        assert_eq!(
            parse_latest(b"{\"tag_name\"\n:\t\"0.2.0\"}"),
            Some([0, 2, 0])
        );
        // Hostile or broken bodies.
        let bad: [&[u8]; 12] = [
            b"",
            b"\"tag_name\"",
            b"{\"tag_name\": 123}",
            b"{\"tag_name\": \"v1.2.3",
            b"{\"tag_name\": \"v1.2.3-rc1\"}",
            b"{\"tag_name\": \"../../evil\"}",
            b"{\"tag_name\": \"https://evil.example/1.2.3\"}",
            b"{\"tag_name\": \"\"}",
            br#"{"body":"say \"tag_name\": \"9.9.9\" here"}"#,
            b"{\"tag_name\": \"\xff\xfe\"}",
            b"<html>rate limited</html>",
            b"{\"tag_name\" \"1.0.0\"}",
        ];
        for body in bad {
            assert_eq!(
                parse_latest(body),
                None,
                "{:?}",
                String::from_utf8_lossy(body)
            );
        }
        // Invalid UTF-8 elsewhere in the body does not hide the tag.
        assert_eq!(
            parse_latest(b"{\"body\":\"\xff\",\"tag_name\":\"1.0.0\"}"),
            Some([1, 0, 0])
        );
    }

    #[test]
    fn the_install_question_is_asked_only_on_a_new_interactive_install() {
        assert_eq!(setup(None, false, false), Setup::Ask);
        assert_eq!(
            setup(None, true, false),
            Setup::Keep,
            "--quiet asks nothing and keeps the setting"
        );
        assert_eq!(
            setup(None, false, true),
            Setup::Keep,
            "an update asks nothing and keeps the setting"
        );
        assert_eq!(
            setup(None, true, true),
            Setup::Keep,
            "Update now's own install"
        );
        for (quiet, installed) in [(false, false), (true, false), (false, true), (true, true)] {
            assert_eq!(setup(Some(true), quiet, installed), Setup::Set(true));
            assert_eq!(setup(Some(false), quiet, installed), Setup::Set(false));
        }
    }

    #[test]
    fn a_releases_exe_and_its_url_come_from_the_numbers() {
        let arch = if cfg!(target_arch = "aarch64") {
            "arm64"
        } else {
            "x64"
        };
        assert_eq!(asset_name([1, 2, 3]), format!("rexplorer-1.2.3-{arch}.exe"));
        assert_eq!(
            release_path([1, 0, 10], SUMS),
            "/CodingDiego/rexplorer/releases/download/v1.0.10/SHA256SUMS.txt"
        );
        assert_eq!(
            release_path([0, 2, 0], &asset_name([0, 2, 0])),
            format!("/CodingDiego/rexplorer/releases/download/v0.2.0/rexplorer-0.2.0-{arch}.exe")
        );
        // Anything but a plain version is refused before any request.
        let asked = std::cell::Cell::new(false);
        let fetch = |_: &str, _: usize| {
            asked.set(true);
            Err(Failure::Download)
        };
        for bad in ["", "1.0.0-rc.1", "../../x", "1.0.0/../../evil", "https://evil.example/1.0.0"] {
            assert_eq!(install_release(bad, fetch), Err(Failure::Verify), "{bad:?}");
        }
        assert!(!asked.get());
    }

    #[test]
    fn sha256sums_is_read_strictly() {
        let (a, b) = ("ab".repeat(32), "0F".repeat(32));
        let want_a = [0xab; 32];
        let name = "rexplorer-1.2.3-x64.exe";
        let ok = |t: &str| sum_of(t.as_bytes(), name);
        assert_eq!(ok(&format!("{a}  {name}\n")), Ok(want_a));
        assert_eq!(ok(&format!("{a}  {name}")), Ok(want_a), "no final newline");
        assert_eq!(
            ok(&format!("{a} *{name}\n")),
            Ok(want_a),
            "binary-mode marker"
        );
        assert_eq!(
            ok(&format!("{b}  x.zip\r\n{a}  {name}\r\n")),
            Ok(want_a),
            "CRLF, as Set-Content writes it"
        );
        assert_eq!(
            ok(&format!(
                "{b}  x.zip\n{b}  rexplorer-1.2.3-x64/rexplorer.exe\n"
            )),
            Err(Failure::NotPublished),
            "listed only in a folder"
        );
        assert_eq!(
            ok(&format!("{a}  rexplorer-1.2.3-arm64.exe\n")),
            Err(Failure::NotPublished),
            "another build's exe"
        );
        assert_eq!(
            ok(&format!("{a}  sub/{name}\n")),
            Err(Failure::NotPublished),
            "a path in the name is another file"
        );
        for bad in [
            format!("{}  {name}\n", &a[..62]),
            format!("{a}x  {name}\n"),
            format!("{a}{name}\n"),
            format!("{a}  \n"),
            format!("{a}  {name}\n{b}  {name}\n"),
            format!("{a}  {name}\n{a}  {name}\n"),
            format!("{a}  x.zip\n\n{a}  {name}\n"),
            format!("{a}  {name} extra\n"),
            format!("+{}  {name}\n", &a[1..]),
            format!("{}  {name}\n", "g".repeat(64)),
            format!("{a}  {name}\0\n"),
            format!("{}\u{e9}{}  {name}\n", &a[..10], &a[12..]),
            String::new(),
            "<html>not found</html>".into(),
        ] {
            assert_eq!(ok(&bad), Err(Failure::Verify), "{bad:?}");
        }
        assert_eq!(sum_of(b"\xff\xfe", name), Err(Failure::Verify));
    }

    #[test]
    fn sha256_of_known_bytes() {
        let hex = |h: [u8; 32]| h.iter().map(|b| format!("{b:02x}")).collect::<String>();
        assert_eq!(
            hex(sha256(b"").unwrap()),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            hex(sha256(b"abc").unwrap()),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    /// A minimal PE header: MZ, e_lfanew, the signature, Machine and Characteristics.
    fn pe(machine: u16, characteristics: u16) -> Vec<u8> {
        let mut b = vec![0u8; 0x80 + 24];
        b[..2].copy_from_slice(b"MZ");
        b[0x3c..0x40].copy_from_slice(&0x80u32.to_le_bytes());
        b[0x80..0x84].copy_from_slice(b"PE\0\0");
        b[0x84..0x86].copy_from_slice(&machine.to_le_bytes());
        b[0x96..0x98].copy_from_slice(&characteristics.to_le_bytes());
        b
    }

    #[test]
    fn only_an_exe_for_this_machine_passes() {
        assert!(is_exe_for(&pe(0x8664, 0x0022), 0x8664));
        assert!(is_exe_for(&pe(0xAA64, 0x0022), 0xAA64));
        assert!(
            !is_exe_for(&pe(0xAA64, 0x0022), 0x8664),
            "another architecture"
        );
        assert!(!is_exe_for(&pe(0x014c, 0x0102), 0x8664), "x86");
        assert!(!is_exe_for(&pe(0x8664, 0x2022), 0x8664), "a DLL");
        assert!(
            !is_exe_for(&pe(0x8664, 0x0020), 0x8664),
            "not marked executable"
        );
        let mut zm = pe(0x8664, 0x0022);
        zm[0] = b'Z';
        assert!(!is_exe_for(&zm, 0x8664));
        let mut far = pe(0x8664, 0x0022);
        far[0x3c..0x40].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(!is_exe_for(&far, 0x8664), "e_lfanew past the end");
        assert!(
            !is_exe_for(&pe(0x8664, 0x0022)[..0x90], 0x8664),
            "cut short"
        );
        assert!(!is_exe_for(b"", 0x8664));
        let me = std::fs::read(std::env::current_exe().unwrap()).unwrap();
        assert!(
            is_exe_for(&me, ARCH.1),
            "this test exe is one for this machine"
        );
    }

    #[test]
    fn a_body_over_its_cap_fails_whole() {
        // `read` hands out `total` bytes in chunks of up to 1000.
        let reader = |total: usize| {
            let mut left = total;
            move |buf: &mut [u8]| {
                let n = left.min(1000).min(buf.len());
                buf[..n].fill(7);
                left -= n;
                Some(n)
            }
        };
        let later = Instant::now() + DEADLINE;
        assert_eq!(
            read_capped(reader(5000), 5000, later).map(|b| b.len()),
            Some(5000),
            "exactly the cap"
        );
        assert_eq!(
            read_capped(reader(5001), 5000, later),
            None,
            "one byte more is a failure, not a cut"
        );
        assert_eq!(read_capped(reader(0), 5000, later), Some(vec![]));
        assert_eq!(
            read_capped(|_: &mut [u8]| None, 5000, later),
            None,
            "a read error"
        );
        assert_eq!(
            read_capped(|b: &mut [u8]| Some(b.len() + 1), usize::MAX, later),
            None,
            "a count past the buffer"
        );
        // A body that trickles in, a byte per read, ends at the deadline however small it is.
        let until = Instant::now() + Duration::from_millis(50);
        let trickle = |b: &mut [u8]| {
            std::thread::sleep(Duration::from_millis(5));
            b[0] = 1;
            Some(1)
        };
        assert_eq!(
            read_capped(trickle, usize::MAX, until),
            None,
            "past the deadline"
        );
        assert!(Instant::now() < until + Duration::from_secs(1));
        assert_eq!(
            read_capped(reader(10), 5000, Instant::now()),
            None,
            "a deadline already passed"
        );
        // install_release refuses what a fetch returns over its cap too, before hashing or running anything.
        let big =
            |path: &str, cap: usize| Ok(vec![0u8; if path.ends_with(SUMS) { cap + 1 } else { 0 }]);
        assert_eq!(install_release("1.2.3", big), Err(Failure::Download));
        let name = asset_name([1, 2, 3]);
        let sums = format!("{}  {name}\n", "00".repeat(32));
        let exe = |path: &str, cap: usize| {
            Ok(if path.ends_with(SUMS) {
                sums.clone().into_bytes()
            } else {
                vec![0u8; cap + 1]
            })
        };
        assert_eq!(install_release("1.2.3", exe), Err(Failure::Download));
        assert_eq!((MAX_SUMS, MAX_EXE), (64 << 10, 64 << 20));
    }

    #[test]
    fn a_release_without_the_exe_or_a_wrong_one_installs_nothing() {
        let name = asset_name([1, 2, 3]);
        let me = std::fs::read(std::env::current_exe().unwrap()).unwrap();
        let hex = |h: [u8; 32]| h.iter().map(|b| format!("{b:02x}")).collect::<String>();
        let other = hex(sha256(b"something else").unwrap());
        let cases: [(String, Vec<u8>, Failure); 4] = [
            // 1.0.0's list: zips and folder paths only, so no request for an exe.
            (
                format!(
                    "{other}  rexplorer-1.2.3-x64.zip\r\n{other}  rexplorer-1.2.3-x64/rexplorer.exe\r\n"
                ),
                vec![],
                Failure::NotPublished,
            ),
            (format!("{other}  {name}\n"), me.clone(), Failure::Verify),
            (
                format!("{}  {name}\n", hex(sha256(b"MZ not a PE").unwrap())),
                b"MZ not a PE".to_vec(),
                Failure::Verify,
            ),
            (
                format!("{}  {name}\n", hex(sha256(&me).unwrap())),
                vec![],
                Failure::NotPublished,
            ),
        ];
        for (i, (sums, exe, want)) in cases.into_iter().enumerate() {
            let got = install_release("1.2.3", |path: &str, _| {
                if path.ends_with(SUMS) {
                    Ok(sums.clone().into_bytes())
                } else if exe.is_empty() {
                    // The exe's own 404, as for releases up to 1.1.0.
                    assert!(
                        i == 3,
                        "case {i}: the exe is never asked for when the list lacks it"
                    );
                    Err(Failure::NotPublished)
                } else {
                    Ok(exe.clone())
                }
            });
            assert_eq!(got, Err(want), "case {i}");
        }
    }

    /// One real, read-only request (run by hand): v1.0.0's SHA256SUMS.txt through `download`, redirect included.
    #[test]
    #[ignore]
    fn live_sha256sums_of_1_0_0() {
        let body = download(&release_path([1, 0, 0], SUMS), MAX_SUMS).unwrap();
        let text = String::from_utf8(body.clone()).unwrap();
        println!("{text}");
        for zip in ["rexplorer-1.0.0-x64.zip", "rexplorer-1.0.0-arm64.zip"] {
            assert!(sum_of(&body, zip).is_ok(), "{zip} listed");
        }
        assert_eq!(
            sum_of(&body, &asset_name([1, 0, 0])),
            Err(Failure::NotPublished),
            "1.0.0 has no bare exe"
        );
    }

    #[test]
    fn update_now_never_offers_an_older_version_than_the_installed_one() {
        assert_eq!(is_newer("1.2.0", "1.1.0"), Some(true));
        assert_eq!(
            is_newer("1.2.0", "1.2.0-rc.1"),
            Some(true),
            "the release after its candidate"
        );
        assert_eq!(is_newer("1.1.0", "1.2.0"), Some(false));
        assert_eq!(is_newer("1.1.0", "1.1.0"), Some(false));
        assert_eq!(
            is_newer("1.1.0", "1.2.0-rc.1"),
            Some(false),
            "a newer pre-release is installed"
        );
        assert_eq!(is_newer("1.1.0", ""), None);
        assert_eq!(is_newer("1.1.0", "junk"), None);
        assert_eq!(is_newer("1.1.0-rc.1", "1.0.0"), None);
    }

    #[test]
    fn a_check_lasts_a_day() {
        let now = SystemTime::now();
        assert!(fresh(now - Duration::from_secs(3600), now));
        assert!(!fresh(now - DAY, now));
        assert!(
            !fresh(now + Duration::from_secs(60), now),
            "a stamp from the future is stale"
        );
    }

    #[test]
    fn a_fresh_stamp_answers_without_asking() {
        let d = std::env::temp_dir().join(format!("rexplorer-update-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        // Just written, so fresh: none of these reach the network.
        std::fs::write(d.join(STAMP), "9.9.9\n").unwrap();
        assert_eq!(check(&d, "0.1.4"), Some("9.9.9".into()));
        assert_eq!(check(&d, "9.9.9"), None);
        for junk in ["", "https://evil.example", "1.0.0-rc1"] {
            std::fs::write(d.join(STAMP), junk).unwrap();
            assert_eq!(check(&d, "0.1.4"), None, "{junk:?}");
        }
        let _ = std::fs::remove_dir_all(&d);
    }
}

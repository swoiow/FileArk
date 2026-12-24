//! Serialize cooperating writers over the entire read/modify/publish
//! sequence. The lock is an OS mutex, not a file that no-op edits create.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::{fs, io};

use windows::Win32::Foundation::{CloseHandle, HANDLE, WAIT_ABANDONED, WAIT_FAILED, WAIT_OBJECT_0};
use windows::Win32::System::Threading::{CreateMutexW, ReleaseMutex, WaitForSingleObject};
use windows::core::HSTRING;

use super::SettingsError;

/// Use the actual token SID, not a configurable path: two config roots
/// may contain links to the same settings target. User-wide serialization
/// also covers that case and processes in distinct logon sessions.
fn user_mutex_name() -> windows::core::Result<HSTRING> {
    use windows::Win32::Foundation::{HLOCAL, LocalFree};
    use windows::Win32::Security::Authorization::ConvertSidToStringSidW;
    use windows::Win32::Security::{GetTokenInformation, TOKEN_QUERY, TOKEN_USER, TokenUser};
    use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
    use windows::core::PWSTR;
    unsafe {
        let mut token = HANDLE::default();
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token)?;
        let mut buf = [0u64; 64];
        let mut n = 0;
        let got = GetTokenInformation(
            token,
            TokenUser,
            Some(buf.as_mut_ptr().cast()),
            size_of_val(&buf) as u32,
            &mut n,
        );
        let _ = CloseHandle(token);
        got?;
        let mut sid = PWSTR::null();
        ConvertSidToStringSidW((*buf.as_ptr().cast::<TOKEN_USER>()).User.Sid, &mut sid)?;
        let user = sid.to_string();
        let _ = LocalFree(Some(HLOCAL(sid.0.cast())));
        Ok(HSTRING::from(format!(
            "Global\\filebox-config-writer-{}",
            user?
        )))
    }
}

/// Held on the calling thread; Windows mutex ownership is thread-local.
pub struct Transaction {
    mutex: HANDLE,
    _thread: std::marker::PhantomData<std::rc::Rc<()>>,
}

pub(super) fn lock(root: &Path) -> Result<Transaction, SettingsError> {
    let name = user_mutex_name().map_err(|e| SettingsError::new(root, io::Error::other(e)))?;
    unsafe {
        let mutex = CreateMutexW(None, false, &name)
            .map_err(|e| SettingsError::new(root, io::Error::other(e)))?;
        let wait = WaitForSingleObject(mutex, 2_000);
        if wait == WAIT_OBJECT_0 || wait == WAIT_ABANDONED {
            // Re-read the file even after abandoned ownership; atomic
            // publication leaves a whole revision (old or new).
            Ok(Transaction {
                mutex,
                _thread: std::marker::PhantomData,
            })
        } else {
            let error = if wait == WAIT_FAILED {
                io::Error::last_os_error()
            } else {
                io::Error::new(io::ErrorKind::TimedOut, "configuration writer is busy")
            };
            let _ = CloseHandle(mutex);
            Err(SettingsError::new(root, error))
        }
    }
}

impl Drop for Transaction {
    fn drop(&mut self) {
        unsafe {
            let _ = ReleaseMutex(self.mutex);
            let _ = CloseHandle(self.mutex);
        }
    }
}

/// An existing symlink is a user's chosen location, not an invitation to
/// truncate its target or replace the link. Atomically publish beside the
/// resolved target. A dangling link (or directory target) fails closed.
pub(super) fn destination(path: &Path) -> io::Result<PathBuf> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => {
            let target = path.canonicalize()?;
            if !target.is_file() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "configuration target is not a file",
                ));
            }
            Ok(target)
        }
        Ok(meta) if meta.is_file() => Ok(path.to_path_buf()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(path.to_path_buf()),
        Err(e) => Err(e),
        Ok(_) => Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "configuration path is not a file",
        )),
    }
}

pub(super) fn publish(path: &Path, text: &[u8]) -> io::Result<()> {
    use std::io::Write;
    let path = destination(path)?;
    static NEXT: AtomicU64 = AtomicU64::new(0);
    // Exclusive temporary creation; never truncate a stale or planted name.
    let (tmp, mut file) = loop {
        let mut tmp = path.as_os_str().to_owned();
        tmp.push(format!(
            ".{}.{}.tmp",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let tmp = PathBuf::from(tmp);
        match fs::OpenOptions::new().write(true).create_new(true).open(&tmp) {
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
            Ok(f) => break (tmp, f),
        }
    };
    let written = file.write_all(text).and_then(|_| file.sync_all());
    drop(file);
    written.and_then(|()| fs::rename(&tmp, &path)).inspect_err(|_| {
        let _ = fs::remove_file(&tmp);
    })
}

/// Tests of configuration contents need ownership, not a particular wait time.
/// Keep the production SID-scoped mutex and its timeout unchanged. Only retry
/// acquisition; never retry an edit, migration, or assertion after it has run.
#[cfg(test)]
pub(super) fn fixture_transaction(root: &Path) -> Transaction {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    loop {
        match lock(root) {
            Err(e)
                if e.kind() == io::ErrorKind::TimedOut && std::time::Instant::now() < deadline =>
            {
                continue;
            }
            result => return result.expect("acquire configuration fixture writer"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fixture(PathBuf);
    impl Fixture {
        fn new() -> Self {
            let nonce = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let path =
                std::env::temp_dir().join(format!("filebox-writer-{}-{nonce}", std::process::id()));
            fs::create_dir(&path).unwrap();
            Self(path)
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    // env: a fresh test process uses the same actual Windows account/mutex.
    #[test]
    #[ignore = "subprocess entry; driven by configuration_writer_serializes_processes"]
    fn writer_child() {
        let Some(root) = std::env::var_os("FILEBOX_TEST_WRITER_ROOT") else {
            return;
        };
        let root = PathBuf::from(root);
        fs::write(root.join("child-ready"), "").unwrap();
        let expire = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while !root.join("child-go").exists() && std::time::Instant::now() < expire {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(root.join("child-go").exists());
        let _fixture_guard = fixture_transaction(&root);
        super::super::edit_keys(&root, &[("general", "language", Some("zh"))]).unwrap();
    }

    // env: invokes the running Windows test executable.
    #[test]
    fn configuration_writer_serializes_processes() {
        let fixture = Fixture::new();
        let root = &fixture.0;
        fs::write(
            root.join("settings.ini"),
            "[general]\r\nprofile=default\r\nlanguage=en\r\n; kept\r\n",
        )
        .unwrap();
        // Acquire before spawning: the child must not spend its handshake
        // deadline waiting for an unrelated fixture to release the mutex.
        let held = fixture_transaction(root);
        let mut child = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "settings::writer::tests::writer_child", "--ignored"])
            .env("FILEBOX_TEST_WRITER_ROOT", root)
            .spawn()
            .unwrap();
        let expire = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while !root.join("child-ready").exists() && std::time::Instant::now() < expire {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let ready = root.join("child-ready").exists();
        if ready {
            fs::write(root.join("child-go"), "").unwrap();
            // Give the child a chance to reach the blocked acquisition. The
            // parent commits a separate key while still holding the mutex.
            std::thread::sleep(std::time::Duration::from_millis(50));
            super::super::edit_keys(root, &[("general", "profile", Some("other"))]).unwrap();
        }
        drop(held);
        if !ready {
            let _ = child.kill();
        }
        assert!(child.wait().unwrap().success() && ready);
        let text = fs::read_to_string(root.join("settings.ini")).unwrap();
        assert!(text.contains("profile=other\r\n"));
        assert!(text.contains("language=zh\r\n"));
        assert!(text.contains("; kept\r\n"));
    }

    // env: Windows developer mode or symlink privilege; skip when unavailable.
    #[test]
    fn symlink_target_is_replaced_without_replacing_link() {
        use std::os::windows::fs::symlink_file;
        let f = Fixture::new();
        let target = f.0.join("dotfile.ini");
        let link = f.0.join("settings.ini");
        fs::write(&target, "[general]\nlanguage=en\n").unwrap();
        if let Err(e) = symlink_file(&target, &link) {
            if matches!(e.raw_os_error(), Some(5 | 1314)) {
                return;
            }
            panic!("symlink: {e}");
        }
        let _fixture_guard = fixture_transaction(&f.0);
        super::super::edit_keys(&f.0, &[("general", "language", Some("zh"))]).unwrap();
        assert!(link.is_symlink());
        assert_eq!(
            fs::read_to_string(&target).unwrap(),
            "[general]\nlanguage=zh\n"
        );
        fs::remove_file(&target).unwrap();
        assert!(publish(&link, b"new").is_err());
        assert!(link.is_symlink());
        assert!(!target.exists());
    }
}

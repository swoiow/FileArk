//! "Update now" from a found version to an installed copy, without the network: the two downloads are local bytes
//! (this build's exe and a SHA256SUMS.txt made for it), and the real `--install --quiet` installs into a scratch
//! folder and a scratch registry base, as the tests in crates/core/src/install.rs do; `--uninstall --quiet` ends it.
use rexplorer_core::update::{self, Failure};

const RELEASE: &str = "/CodingDiego/rexplorer/releases/download/v9.8.7/";

/// The release v9.8.7 as `install_release` downloads it; any other request fails the test.
fn serve<'a>(
    sums: &'a str,
    name: &'a str,
    exe: &'a [u8],
) -> impl Fn(&str, usize) -> Result<Vec<u8>, Failure> + 'a {
    move |path, _| match path.strip_prefix(RELEASE) {
        Some("SHA256SUMS.txt") => Ok(sums.as_bytes().to_vec()),
        Some(f) if f == name => Ok(exe.to_vec()),
        _ => panic!("unexpected request {path}"),
    }
}

/// This build's exe run with `args` under the scratch environment: whether it exited 0.
fn rexplorer(args: &[&str]) -> bool {
    std::process::Command::new(env!("CARGO_BIN_EXE_rexplorer"))
        .args(args)
        .status()
        .unwrap()
        .success()
}

fn reg(args: &[&str]) -> bool {
    let exe =
        std::path::Path::new(&std::env::var_os("SystemRoot").unwrap()).join(r"System32\reg.exe");
    std::process::Command::new(exe).args(args).output().unwrap().status.success()
}

#[test]
fn update_now_installs_the_checked_exe_into_a_scratch_install() {
    let exe = std::fs::read(env!("CARGO_BIN_EXE_rexplorer")).unwrap();
    assert!(exe.len() <= update::MAX_EXE, "{} bytes", exe.len());
    let pid = std::process::id();
    let root = std::env::temp_dir().join(format!("rexplorer-update-now-{pid}"));
    let key = format!(r"HKCU\Software\rexplorer-test-update-now-{pid}");
    let (dir, temp, profile) = (root.join("app"), root.join("temp"), root.join("appdata"));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&temp).unwrap();
    // SAFETY: the only test in this binary, so nothing reads the environment meanwhile; the installer inherits it.
    unsafe {
        std::env::set_var("REXPLORER_INSTALL_DIR", &dir);
        std::env::set_var("REXPLORER_REG_BASE", format!(r"{}\Software", &key[5..]));
        std::env::set_var("APPDATA", &profile);
        std::env::set_var("TMP", &temp);
        std::env::set_var("TEMP", &temp);
        // Under a test base without both, install makes no Start menu shortcut.
        std::env::remove_var("REXPLORER_PROGRAMS_DIR");
        std::env::remove_var("REXPLORER_STARTUP_DIR");
    }
    let arp = format!(r"{key}\Software\Microsoft\Windows\CurrentVersion\Uninstall\rexplorer");
    let hex: String = update::sha256(&exe).unwrap().iter().map(|b| format!("{b:02x}")).collect();
    let name = update::asset_name([9, 8, 7]);
    let sums = format!(
        "{}  rexplorer-9.8.7-x64.zip\r\n{hex}  {name}\r\n",
        "00".repeat(32)
    );
    let temp_left = || std::fs::read_dir(&temp).unwrap().count();
    // Update now's folder sits in the install folder; any left behind there is a leak.
    let update_left = || {
        std::fs::read_dir(&dir).map_or(0, |d| {
            d.flatten()
                .filter(|e| e.file_name().to_string_lossy().starts_with(update::UPDATE_DIR))
                .count()
        })
    };

    // One byte changed after the list was made: nothing runs, nothing is installed, nothing is left behind.
    let mut tampered = exe.clone();
    let mid = tampered.len() / 2;
    tampered[mid] ^= 1;
    let r = update::install_release("9.8.7", serve(&sums, &name, &tampered));
    let refused = (r, dir.exists(), reg(&["query", &arp]), temp_left());
    // The release as published, but no install folder to run it from: nothing runs and no folder is made.
    let r = update::install_release("9.8.7", serve(&sums, &name, &exe));
    let not_installed = (r, dir.exists(), temp_left());

    // Installed as --install --quiet does, then updated twice over that copy by the downloaded exe itself.
    let installed_first = rexplorer(&["--install", "--quiet"]);
    let first = update::install_release("9.8.7", serve(&sums, &name, &exe));
    let installed = (
        dir.join("install.txt").is_file(),
        std::fs::read(dir.join("rexplorer.exe")).ok() == Some(exe.clone()),
    );
    let listed = reg(&["query", &arp, "/v", "DisplayVersion"]);
    let again = update::install_release("9.8.7", serve(&sums, &name, &exe));
    let left = (update_left(), temp_left());
    // --install --quiet keeps the update setting as it is: no profile was written.
    let profile_written = profile.join(r"rexplorer\settings.ini").exists();
    // A newer version installed meanwhile is left alone: an install would have put this build's version back.
    let newer = reg(&["add", &arp, "/v", "DisplayVersion", "/d", "99.0.0", "/f"]);
    let kept = (
        update::install_release("9.8.7", serve(&sums, &name, &exe)),
        reg(&["query", &arp, "/f", "99.0.0", "/d", "/e"]),
    );
    // The update folder is not part of the installation: an uninstall afterwards leaves nothing.
    let uninstalled = rexplorer(&["--uninstall", "--quiet"]);
    let after = (dir.exists(), reg(&["query", &arp]));

    let _ = reg(&["delete", &key, "/f"]);
    let _ = std::fs::remove_dir_all(&root);
    assert_eq!(refused, (Err(Failure::Verify), false, false, 0));
    assert_eq!(not_installed, (Err(Failure::Install), false, 0));
    assert!(installed_first, "--install --quiet into the scratch folder");
    assert_eq!(first, Ok(()));
    assert_eq!(installed, (true, true));
    assert!(listed, "the Apps and Features entry under the scratch base");
    assert_eq!(again, Ok(()), "an update over the installed copy");
    assert_eq!(
        left,
        (0, 0),
        "the update folder is deleted and nothing goes to %TEMP%"
    );
    assert!(!profile_written);
    assert_eq!(
        (newer, kept),
        (true, (Ok(()), true)),
        "9.8.7 is not installed over 99.0.0"
    );
    assert!(uninstalled, "--uninstall --quiet");
    assert_eq!(
        after,
        (false, false),
        "the install folder and the Apps entry are gone"
    );
}

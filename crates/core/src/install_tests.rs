use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RegDeleteTreeW};
use windows::core::w;

use super::*;
use crate::register::read_default;

/// A scratch registry root (its own, so parallel tests never share a key a rollback deletes) and install dir.
struct Scratch {
    root: String,
    base: String,
    dir: PathBuf,
}

impl Scratch {
    fn new(tag: &str) -> Self {
        let root = format!(
            r"Software\rexplorer-test-rollback-{tag}-{}",
            std::process::id()
        );
        let dir = std::env::temp_dir()
            .join(format!("rexplorer-rollback-{tag}-{}", std::process::id()))
            .join("app");
        let s = Scratch {
            base: format!(r"{root}\Software"),
            root,
            dir,
        };
        s.clean();
        s
    }

    fn clean(&self) {
        let _ = unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, &HSTRING::from(&self.root)) };
        let _ = std::fs::remove_dir_all(self.dir.parent().unwrap());
    }

    /// Every value install or take-over writes that exists now, as `key\name=data` lines.
    fn registry(&self) -> Vec<String> {
        let names = [
            "",
            "DelegateExecute",
            "Path",
            "DisplayName",
            "DisplayVersion",
            "Publisher",
            "InstallLocation",
            "DisplayIcon",
            "UninstallString",
            "NoModify",
            "NoRepair",
        ];
        let mut out = vec![];
        for k in known_keys(&self.base) {
            for name in names {
                let n = HSTRING::from(name);
                if let Some((ty, data)) = read_raw(&HSTRING::from(&k), PCWSTR(n.as_ptr())) {
                    out.push(format!(r"{k}\{name}={ty}:{}", show_raw(ty, &data)));
                }
            }
        }
        out
    }

    /// Uninstall removes the scratch parent only when TEMP sits below LOCALAPPDATA (the
    /// removable() safety rule); elsewhere the empty parent staying is correct behavior.
    fn parent_removable(&self) -> bool {
        let real = |p: &Path| std::fs::canonicalize(p).ok();
        match (
            real(self.dir.parent().unwrap()),
            std::env::var_os("LOCALAPPDATA").and_then(|l| real(Path::new(&l))),
        ) {
            (Some(parent), Some(local)) => parent.starts_with(&local) && parent != local,
            _ => false,
        }
    }

    fn exe(&self) -> PathBuf {
        self.dir.join(EXE)
    }

    fn failing(&self, at: &'static str, takeover: bool) -> Failed {
        FAIL_AT.set(Some(at));
        let r = if takeover {
            take_over(&self.dir, &self.base, &self.exe())
        } else {
            install(&self.dir, &self.base)
        };
        FAIL_AT.set(None);
        r.expect_err("the run was made to fail")
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        self.clean();
    }
}

#[test]
fn only_a_run_s_own_temp_folders_name_its_pid() {
    assert_eq!(run_pid("rexplorer-show-42"), Some(42));
    assert_eq!(run_pid("rexplorer-sftp-42-0123456789abcdef"), Some(42));
    for other in [
        "rexplorer-sftp-exit-42",
        "rexplorer-sftp-42",
        "rexplorer-sftp-42-xyz",
        "rexplorer-sftp-+42-0123456789abcdef",
        "rexplorer-show-42-1",
        "rexplorer-sftp-test",
    ] {
        assert_eq!(run_pid(other), None, "{other}");
    }
}

#[test]
fn update_folders_of_a_gone_rexplorer_are_swept_and_no_others() {
    let s = Scratch::new("sweep");
    std::fs::create_dir_all(&s.dir).unwrap();
    // No process has this pid: Windows hands out multiples of 4.
    let gone = 4_294_967_291u32;
    let me = std::process::id();
    let kept = [
        format!("rexplorer-update-{me}-1a2b"),
        format!("rexplorer-update-+{gone}-1a2b"),
        format!("rexplorer-update-{gone}-"),
        format!("rexplorer-update-{gone}-xyz"),
        format!("rexplorer-update-{gone}"),
        format!("rexplorer-show-{gone}"),
    ];
    for n in kept.iter().chain([&format!("rexplorer-update-{gone}-1a2b")]) {
        std::fs::create_dir(s.dir.join(n)).unwrap();
    }
    std::fs::write(
        s.dir.join(format!("rexplorer-update-{gone}-1a2b")).join("rexplorer.exe"),
        "x",
    )
    .unwrap();
    let file = format!("rexplorer-update-{gone}-1a2c");
    std::fs::write(s.dir.join(&file), "a file, not a folder").unwrap();
    remove_update_dirs_in(&s.dir);
    let mut want: Vec<String> = kept.into_iter().chain([file]).collect();
    want.sort();
    assert_eq!(files(&s.dir), want);
}

#[test]
fn uninstall_removes_an_update_folder_left_behind() {
    let s = Scratch::new("leftover");
    install(&s.dir, &s.base).unwrap();
    let left = s.dir.join("rexplorer-update-4294967291-1a2b");
    std::fs::create_dir(&left).unwrap();
    std::fs::write(left.join("rexplorer.exe"), "x").unwrap();
    uninstall_in(&s.dir, &s.base, None).unwrap();
    assert!(!s.dir.exists(), "{:?}", files(&s.dir));
}

#[test]
fn the_installed_version_is_the_apps_entrys() {
    let s = Scratch::new("version");
    assert_eq!(installed_version(&s.base), None);
    install(&s.dir, &s.base).unwrap();
    assert_eq!(
        installed_version(&s.base).as_deref(),
        Some(env!("CARGO_PKG_VERSION"))
    );
    register::set_sz(&HSTRING::from(arp(&s.base)), w!("DisplayVersion"), "1.2.3").unwrap();
    assert_eq!(installed_version(&s.base).as_deref(), Some("1.2.3"));
}

#[test]
fn rollback_after_a_fresh_install_removes_everything() {
    let s = Scratch::new("fresh");
    let failed = s.failing("end", false);
    assert!(
        s.exe().is_file() && is_installed(&s.dir),
        "the install got to its end"
    );
    assert_eq!(s.registry().len(), 8, "{:?}", s.registry());
    failed.rollback.run().unwrap();
    assert!(
        !key_exists(&s.root),
        "every key the install created is gone"
    );
    assert!(!s.dir.exists(), "the install dir is gone");
    if s.parent_removable() {
        assert!(
            !s.dir.parent().unwrap().exists(),
            "the parent it created below LOCALAPPDATA is gone"
        );
    }
}

#[test]
fn rollback_after_an_update_restores_the_previous_install() {
    let s = Scratch::new("update");
    install(&s.dir, &s.base).unwrap();
    // The previous install, made distinguishable from what the update writes, a DWORD included.
    std::fs::write(s.exe(), "previous exe").unwrap();
    std::fs::write(s.dir.join(RECORD), "previous record\n").unwrap();
    let ap = HSTRING::from(arp(&s.base));
    register::set_sz(&ap, w!("DisplayVersion"), "0.0.1").unwrap();
    let (ty, data) = dword(0);
    set_raw(&ap, w!("NoRepair"), ty, &data).unwrap();
    let before = s.registry();
    assert!(
        before.iter().any(|v| v.ends_with(r"\NoRepair=4:0")),
        "{before:?}"
    );
    // Fails at install.txt, the last step: the exe and every value are rewritten by then.
    let failed = s.failing(RECORD, false);
    assert_ne!(
        std::fs::read(s.exe()).unwrap(),
        b"previous exe",
        "the update replaced the exe"
    );
    assert_ne!(s.registry(), before, "the update rewrote values");
    failed.rollback.run().unwrap();
    assert_eq!(std::fs::read(s.exe()).unwrap(), b"previous exe");
    assert_eq!(
        std::fs::read_to_string(s.dir.join(RECORD)).unwrap(),
        "previous record\n"
    );
    assert_eq!(s.registry(), before);
    assert_eq!(
        files(&s.dir),
        ["install.txt", "rexplorer.exe"],
        "no backups left"
    );
}

#[test]
fn rollback_restores_a_previous_registration_instead_of_deleting_it() {
    let s = Scratch::new("prior");
    register::register(&classes(&s.base), Path::new(r"C:\elsewhere\rexplorer.exe")).unwrap();
    let before = s.registry();
    assert_eq!(before.len(), 10);
    let failed = s.failing("Path", true);
    assert!(
        s.registry().iter().any(|v| v.contains(&s.dir.display().to_string())),
        "the take-over rewrote values"
    );
    failed.rollback.run().unwrap();
    assert_eq!(s.registry(), before);
    assert!(!key_exists(&app_paths(&s.base)) && !s.dir.exists());
}

#[test]
fn plan_and_summaries_keep_paths_and_commands_verbatim() {
    let dir = Path::new(r"C:\x\app");
    let real = plan(dir, REAL_REG_BASE);
    // The product name is FileArk; the binary and registered paths deliberately
    // retain their existing rexplorer identity until a separate migration.
    assert_eq!(
        real.lines().next(),
        Some(r"Copy FileArk to C:\x\app\rexplorer.exe"),
        "{real}"
    );
    for want in [
        "Start menu",
        r"HKCU\Software\Microsoft\Windows\CurrentVersion\Uninstall\rexplorer",
        "rexplorer --uninstall",
        "rexplorer --register",
        "HKLM",
    ] {
        assert!(real.contains(want), "{want}\n{real}");
    }
    for not in ["Classes", "App Paths", "Win+E"] {
        assert!(
            !real.contains(not),
            "the standalone plan changes no association: {not}\n{real}"
        );
    }
    assert!(
        !plan(dir, r"Software\rexplorer-test").contains("Start menu"),
        "a test base leaves the Start menu alone"
    );
    let tp = takeover_plan(REAL_REG_BASE, &dir.join(EXE));
    for want in [
        r"HKCU\Software\Classes\{Folder, Directory, Drive}\shell\open\command",
        register::EXPLORER_CLSID,
        r"HKCU\Software\Microsoft\Windows\CurrentVersion\App Paths\explorer.exe",
        r#""C:\x\app\rexplorer.exe""#,
        "rexplorer --unregister",
        r"scripts\restore-explorer.ps1",
        "desktop",
    ] {
        assert!(tp.contains(want), "{want}\n{tp}");
    }
    let s = Scratch::new("summary");
    let sum = install(&s.dir, &s.base).unwrap();
    assert!(
        sum.starts_with("Copied to ") && sum.contains("Windows Explorer still opens folders"),
        "{sum}"
    );
    let sum = take_over(&s.dir, &s.base, &s.exe()).unwrap();
    assert!(
        sum.contains("Programs that start explorer.exe by name get FileArk"),
        "{sum}"
    );
    let un = uninstall(&s.dir, &s.base).unwrap();
    assert!(
        un.contains("open Windows Explorer again") && un.contains("Removed "),
        "{un}"
    );
    let err = uninstall(&s.dir, &s.base).unwrap_err().message();
    assert!(
        err.contains("is not installed in") && err.contains("install.txt"),
        "{err}"
    );
}

#[test]
fn rollback_summary_lists_what_it_could_not_restore() {
    use std::os::windows::fs::OpenOptionsExt;
    let s = Scratch::new("summary-fail");
    let failed = s.failing("end", false);
    // Held open without sharing, so deleting it fails and the rollback lists it.
    let held = std::fs::OpenOptions::new().read(true).share_mode(0).open(s.exe()).unwrap();
    let err = failed.rollback.run().unwrap_err().message();
    drop(held);
    assert!(
        err.starts_with("Roll back could not restore these; fix them by hand:"),
        "{err}"
    );
    assert!(err.contains("rexplorer.exe: delete it"), "{err}");
}

fn files(dir: &Path) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    v.sort();
    v
}

#[test]
fn a_successful_update_leaves_no_backups() {
    let s = Scratch::new("success");
    install(&s.dir, &s.base).unwrap();
    install(&s.dir, &s.base).unwrap();
    assert_eq!(files(&s.dir), ["install.txt", "rexplorer.exe"]);
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn LoadLibraryExW(name: PCWSTR, file: isize, flags: u32) -> isize;
    fn FreeLibrary(module: isize) -> i32;
}

/// Maps `exe` as an image, like a running exe: it can be renamed but not deleted until `FreeLibrary`.
fn run_image(exe: &Path) -> isize {
    let image = unsafe { LoadLibraryExW(PCWSTR(HSTRING::from(exe.as_os_str()).as_ptr()), 0, 0x20) };
    assert_ne!(image, 0);
    image
}

#[test]
fn a_successful_update_over_a_running_exe_moves_it_to_old() {
    let s = Scratch::new("running");
    install(&s.dir, &s.base).unwrap();
    let user = user_files(&s);
    let image = run_image(&s.exe());
    install(&s.dir, &s.base).unwrap();
    unsafe { FreeLibrary(image) };
    for (p, bytes) in user {
        assert_eq!(
            std::fs::read(&p).unwrap(),
            bytes,
            "settings carry over: {}",
            p.display()
        );
    }
    assert_eq!(
        files(&s.dir),
        ["install.txt", "rexplorer.exe", "rexplorer.old"]
    );
    remove_old_in(&s.dir);
    assert_eq!(
        files(&s.dir),
        ["install.txt", "rexplorer.exe"],
        "the next start deletes the old copy"
    );
}

/// Settings, themes and the session file as the app keeps them (outside the install dir), plus their bytes.
fn user_files(s: &Scratch) -> Vec<(PathBuf, Vec<u8>)> {
    let data = s.dir.parent().unwrap().join("appdata");
    std::fs::create_dir_all(data.join("themes")).unwrap();
    let paths = [
        data.join("settings.ini"),
        data.join("themes").join("mine.ini"),
        data.join("session.ini"),
    ];
    paths
        .into_iter()
        .map(|p| {
            std::fs::write(&p, format!("keep {}", p.display())).unwrap();
            let b = std::fs::read(&p).unwrap();
            (p, b)
        })
        .collect()
}

/// #64 and #65 from a 0.1.4 install: its one record holds the folder keys and the Startup shortcut and there is no
/// takeover.txt. The new --install, then --unregister, then --uninstall leave the base as it was before.
#[test]
fn a_0_1_4_install_upgrades_unregisters_and_uninstalls_to_the_original_base() {
    let s = Scratch::new("v014");
    let scratch = s.dir.parent().unwrap().to_path_buf();
    let (programs, startup) = (scratch.join("Programs"), scratch.join("Startup"));
    std::fs::create_dir_all(&programs).unwrap();
    std::fs::create_dir_all(&startup).unwrap();
    let user = user_files(&s);
    assert!(!key_exists(&s.root));
    // What 0.1.4 left: keys, folder, exe, the verbs and App Paths, both shortcuts, and install.txt listing them.
    let (classes, ap) = (classes(&s.base), app_paths(&s.base));
    let leaves: Vec<String> = register::command_keys(&classes)
        .into_iter()
        .map(|(k, _)| k.to_string_lossy())
        .chain(Some(ap.clone()))
        .collect();
    let mut rec = vec![];
    for leaf in &leaves {
        record_missing_keys(&mut rec, leaf);
    }
    std::fs::create_dir_all(&s.dir).unwrap();
    std::fs::copy(std::env::current_exe().unwrap(), s.exe()).unwrap();
    register::register(&classes, &s.exe()).unwrap();
    register::set_sz(
        &HSTRING::from(&ap),
        PCWSTR::null(),
        &s.exe().display().to_string(),
    )
    .unwrap();
    register::set_sz(
        &HSTRING::from(&ap),
        w!("Path"),
        &s.dir.display().to_string(),
    )
    .unwrap();
    let (start_lnk, desktop_lnk) = (programs.join(START_LNK), startup.join(DESKTOP_LNK));
    for f in [&start_lnk, &desktop_lnk] {
        std::fs::write(f, "0.1.4 shortcut").unwrap();
    }
    rec.push(format!("dir {}", s.dir.display()));
    rec.push(format!("file {}", s.exe().display()));
    rec.extend(leaves.iter().map(|k| format!("value {k}")));
    rec.extend([&start_lnk, &desktop_lnk].map(|f| format!("file {}", f.display())));
    std::fs::write(s.dir.join(RECORD), rec.join("\n") + "\n").unwrap();
    assert!(!s.dir.join(TAKEOVER).exists());

    install_to(&s.dir, &s.base, Some(&programs)).unwrap();
    let record = std::fs::read_to_string(s.dir.join(RECORD)).unwrap();
    assert!(
        rec.iter().all(|l| record.lines().any(|r| r == l)),
        "the upgrade keeps every line of the old record\n{record}"
    );
    assert!(
        record.contains(&format!("named {}|DisplayName", arp(&s.base))),
        "{record}"
    );
    assert!(
        desktop_lnk.is_file(),
        "the upgrade does not touch the Startup shortcut"
    );

    let links = (programs.clone(), startup.clone());
    give_back_in(&s.dir, &s.base, Some(&links)).unwrap();
    assert_eq!(
        s.registry().len(),
        8,
        "only the Apps and Features entry is left: {:?}",
        s.registry()
    );
    assert!(s.exe().is_file(), "--unregister leaves the program");

    uninstall_in(&s.dir, &s.base, Some(&links)).unwrap();
    assert!(
        !start_lnk.exists() && !desktop_lnk.exists(),
        "both shortcuts, the Startup one from the old record"
    );
    assert_eq!(s.registry(), Vec::<String>::new());
    assert!(
        !key_exists(&s.root),
        "the base is as before the old install"
    );
    assert!(!s.dir.exists());
    for (p, bytes) in user {
        assert_eq!(
            std::fs::read(&p).unwrap(),
            bytes,
            "{} is untouched",
            p.display()
        );
    }
}

#[test]
fn shortcut_folders_come_from_the_overrides_or_stay_off_under_a_test_base() {
    let (p, s) = (
        || Some(OsString::from(r"C:\scratch\Programs")),
        || Some(OsString::from(r"C:\scratch\Startup")),
    );
    let both = Some((
        PathBuf::from(r"C:\scratch\Programs"),
        PathBuf::from(r"C:\scratch\Startup"),
    ));
    assert_eq!(
        shortcut_dirs(r"Software\rexplorer-test", p(), s()).unwrap(),
        both
    );
    assert_eq!(shortcut_dirs(REAL_REG_BASE, p(), s()).unwrap(), both);
    assert_eq!(
        shortcut_dirs(r"Software\rexplorer-test", p(), None).unwrap(),
        None
    );
    assert_eq!(
        shortcut_dirs(r"Software\rexplorer-test", None, s()).unwrap(),
        None
    );
    assert_eq!(
        shortcut_dirs(r"Software\rexplorer-test", None, None).unwrap(),
        None
    );
}

/// #64 and #65 in a scratch folder: install (Start menu shortcut only), take over (Startup shortcut), update over
/// a running copy, uninstall; every key, value, shortcut and file either step created is gone.
#[test]
fn install_update_over_a_running_copy_and_uninstall_leave_nothing() {
    let s = Scratch::new("lifecycle");
    let scratch = s.dir.parent().unwrap().to_path_buf();
    let (programs, startup) = (scratch.join("Programs"), scratch.join("Startup"));
    std::fs::create_dir_all(&programs).unwrap();
    std::fs::create_dir_all(&startup).unwrap();
    let (start_lnk, desktop_lnk) = (programs.join(START_LNK), startup.join(DESKTOP_LNK));
    install_to(&s.dir, &s.base, Some(&programs)).unwrap();
    let record = std::fs::read_to_string(s.dir.join(RECORD)).unwrap();
    assert!(
        start_lnk.is_file() && record.contains(&format!("file {}", start_lnk.display())),
        "{record}"
    );
    assert!(
        !desktop_lnk.exists(),
        "a standalone install adds no desktop helper"
    );
    assert_eq!(
        crate::jumplist::link_app_id(&start_lnk).as_deref(),
        Some(crate::jumplist::APP_ID),
        "the Start shortcut shares the windows' taskbar ID"
    );
    take_over_to(&s.dir, &s.base, &s.exe(), Some(&startup)).unwrap();
    let record = std::fs::read_to_string(s.dir.join(TAKEOVER)).unwrap();
    assert!(
        desktop_lnk.is_file() && record.contains(&format!("file {}", desktop_lnk.display())),
        "{record}"
    );
    let image = run_image(&s.exe());
    install_to(&s.dir, &s.base, Some(&programs)).unwrap();
    assert_eq!(
        files(&s.dir),
        ["install.txt", "rexplorer.exe", "rexplorer.old", "takeover.txt"],
        "the running copy is moved aside"
    );
    let me = std::fs::read(std::env::current_exe().unwrap()).unwrap();
    assert!(
        std::fs::read(s.exe()).unwrap() == me,
        "the next launch runs the new copy"
    );
    unsafe { FreeLibrary(image) };
    uninstall_in(&s.dir, &s.base, Some(&(programs.clone(), startup.clone()))).unwrap();
    assert!(
        !start_lnk.exists() && !desktop_lnk.exists(),
        "both shortcuts are gone"
    );
    assert_eq!(s.registry(), Vec::<String>::new());
    assert!(
        !key_exists(&s.root),
        "every key the install created is gone"
    );
    assert!(
        !s.dir.exists(),
        "the exe, the old copy, both records and the folder are gone"
    );
}

#[test]
fn standalone_install_writes_only_the_program_and_take_over_is_separate() {
    let s = Scratch::new("standalone");
    install(&s.dir, &s.base).unwrap();
    assert!(s.exe().is_file() && is_installed(&s.dir));
    for k in register::command_keys(&classes(&s.base))
        .into_iter()
        .map(|(k, _)| k.to_string_lossy())
        .chain(Some(app_paths(&s.base)))
    {
        assert!(
            !key_exists(&k),
            "a standalone install writes no association: {k}"
        );
    }
    assert!(!key_exists(&classes(&s.base)));
    let ap = HSTRING::from(arp(&s.base));
    let exe = s.exe().display().to_string();
    assert_eq!(read_raw(&ap, w!("NoModify")), Some(dword(1)));
    assert_eq!(read_raw(&ap, w!("NoRepair")), Some(dword(1)));
    assert_eq!(
        register::read_sz(&ap, w!("UninstallString")),
        Some(format!("\"{exe}\" --uninstall --quiet"))
    );
    assert_eq!(register::read_sz(&ap, w!("DisplayIcon")), Some(exe.clone()));
    assert_eq!(
        register::read_sz(&ap, w!("InstallLocation")),
        Some(s.dir.display().to_string())
    );
    assert_eq!(
        register::read_sz(&ap, w!("DisplayName")).as_deref(),
        Some("rexplorer")
    );
    take_over(&s.dir, &s.base, &s.exe()).unwrap();
    for (k, _) in register::command_keys(&classes(&s.base)) {
        assert!(
            read_default(&k).is_some_and(|v| v.contains(&exe)),
            "{}",
            k.display()
        );
    }
    assert!(read_default(&HSTRING::from(app_paths(&s.base))).is_some());
    // A second take-over (after an update) keeps the record of what the first one created.
    take_over(&s.dir, &s.base, &s.exe()).unwrap();
    // Another program takes the Drive verb meanwhile: giving back leaves it.
    let drive = HSTRING::from(format!(r"{}\Drive\shell\open\command", classes(&s.base)));
    register::set_sz(&drive, PCWSTR::null(), r"C:\other.exe %1").unwrap();
    let g = give_back(&s.dir, &s.base).unwrap();
    assert!(g.contains("another program"), "{g}");
    assert_eq!(read_default(&drive).as_deref(), Some(r"C:\other.exe %1"));
    assert!(
        !key_exists(&app_paths(&s.base)) && !key_exists(&format!(r"{}\CLSID", classes(&s.base)))
    );
    assert!(
        s.exe().is_file() && key_exists(&arp(&s.base)) && !s.dir.join(TAKEOVER).exists(),
        "the program stays"
    );
    // Refused while another program overrides a verb, changing nothing.
    let refused = take_over(&s.dir, &s.base, &s.exe()).unwrap_err();
    assert!(
        refused.rollback.is_empty() && refused.error.message().contains("Another program"),
        "{}",
        refused.error.message()
    );
    assert!(!key_exists(&app_paths(&s.base)));
    register::delete_value(&drive, PCWSTR::null()).unwrap();
    uninstall(&s.dir, &s.base).unwrap();
    assert!(!key_exists(&arp(&s.base)), "the ARP key is gone");
    assert!(!s.dir.exists(), "the install dir is gone");
    if s.parent_removable() {
        assert!(
            !s.dir.parent().unwrap().exists(),
            "the parent below LOCALAPPDATA is gone"
        );
    }
    assert!(
        uninstall(&s.dir, &s.base).is_err(),
        "nothing left to uninstall"
    );
}

#[test]
fn a_record_removes_only_the_install_folder_and_its_parents_below_localappdata() {
    let local = Path::new(r"C:\Users\u\AppData\Local");
    let dir = local.join(r"Programs\rexplorer");
    assert!(removable(&dir, &dir, Some(local)));
    assert!(removable(&local.join("Programs"), &dir, Some(local)));
    for not in [
        local.to_path_buf(),
        local.join("Other"),
        PathBuf::from(r"C:\Users\u"),
        PathBuf::from(r"C:\"),
    ] {
        assert!(!removable(&not, &dir, Some(local)), "{}", not.display());
    }
    assert!(
        !removable(&local.join("Programs"), &dir, None),
        "no %LOCALAPPDATA%: only the install folder"
    );
    assert!(
        !removable(Path::new(r"C:\"), Path::new(r"C:\"), Some(local)),
        "never a drive root"
    );

    // On disk, a record with a foreign folder, one reached through `..` and a relative one: only ours goes.
    let root = std::env::temp_dir().join(format!("rexplorer-remove-dirs-{}", std::process::id()));
    let (ours, foreign) = (root.join("app"), root.join("elsewhere"));
    std::fs::create_dir_all(&ours).unwrap();
    std::fs::create_dir_all(&foreign).unwrap();
    let rec = [
        format!("dir {}", foreign.display()),
        format!(r"dir {}\..\elsewhere", ours.display()),
        "dir elsewhere".to_string(),
        format!("dir {}", ours.display()),
    ];
    remove_dirs(&rec, &ours);
    assert!(!ours.exists(), "the install folder, empty, is removed");
    assert!(
        foreign.is_dir(),
        "a folder that is not ours stays, however the record names it"
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn give_back_without_a_record_uses_the_fixed_list() {
    let s = Scratch::new("norecord");
    let exe = Path::new(r"C:\old\rexplorer.exe");
    register::register(&classes(&s.base), exe).unwrap();
    let ap = HSTRING::from(app_paths(&s.base));
    register::set_sz(&ap, PCWSTR::null(), &exe.display().to_string()).unwrap();
    register::set_sz(&ap, w!("Path"), r"C:\old").unwrap();
    give_back(&s.dir, &s.base).unwrap();
    assert_eq!(s.registry(), Vec::<String>::new());
    assert!(!s.dir.exists(), "no folder is made to give back");
}

#[test]
fn a_record_deletes_only_rexplorers_own_files() {
    let s = Scratch::new("allowlist");
    std::fs::create_dir_all(&s.dir).unwrap();
    let elsewhere = s.dir.parent().unwrap().join("elsewhere");
    std::fs::create_dir_all(&elsewhere).unwrap();
    let (other, ours, foreign_exe) = (
        s.dir.join("notes.txt"),
        s.dir.join(DESKTOP_LNK),
        elsewhere.join(EXE),
    );
    for f in [&other, &ours, &foreign_exe] {
        std::fs::write(f, "x").unwrap();
    }
    // A value of another program's key, an empty key that is not on the way to one of ours, and our own entry.
    let (foreign, empty, ap) = (
        format!(r"{}\Run", s.base),
        format!(r"{}\Other", s.base),
        arp(&s.base),
    );
    register::set_sz(&HSTRING::from(&foreign), w!("DisplayName"), "theirs").unwrap();
    register::set_sz(&HSTRING::from(&empty), w!("x"), "y").unwrap();
    register::delete_value(&HSTRING::from(&empty), w!("x")).unwrap();
    register::set_sz(&HSTRING::from(&ap), w!("DisplayName"), "rexplorer").unwrap();
    let rec = [
        format!("file {}", other.display()),
        format!("file {}", ours.display()),
        format!("file {}", foreign_exe.display()),
        format!("named {foreign}|DisplayName"),
        format!("named {ap}|DisplayName"),
        format!("key {empty}"),
    ];
    revert(&rec, &[], &s.base, &[&s.dir]).unwrap();
    assert!(
        other.is_file(),
        "a record naming another file deletes nothing"
    );
    assert!(
        foreign_exe.is_file(),
        "nor rexplorer.exe in a folder install never writes to"
    );
    assert!(!ours.exists());
    assert_eq!(
        register::read_sz(&HSTRING::from(&foreign), w!("DisplayName")).as_deref(),
        Some("theirs"),
        "another key's value stays"
    );
    assert!(key_exists(&empty), "another empty key stays");
    assert_eq!(
        register::read_sz(&HSTRING::from(&ap), w!("DisplayName")),
        None,
        "the entry's own value goes"
    );
    let script = include_str!("../../../scripts/restore-explorer.ps1");
    let list = format!(
        "$OurFiles = @({})",
        OUR_FILES.map(|f| format!("'{f}'")).join(", ")
    );
    assert!(
        script.contains(&list),
        "restore-explorer.ps1 keeps the same list: {list}"
    );
}

#[test]
fn register_uses_only_the_installed_copy() {
    let s = Scratch::new("registered");
    let err = registered_exe(&s.dir).unwrap_err().message();
    assert!(
        err.contains(&s.dir.display().to_string()) && err.contains("--install"),
        "{err}"
    );
    // An exe without the install record is no install either.
    std::fs::create_dir_all(&s.dir).unwrap();
    std::fs::write(s.exe(), "exe").unwrap();
    assert!(registered_exe(&s.dir).is_err());
    install(&s.dir, &s.base).unwrap();
    assert_eq!(
        registered_exe(&s.dir).unwrap().canonicalize().unwrap(),
        s.exe().canonicalize().unwrap()
    );
}

#[test]
fn take_over_without_an_install_journals_its_folder() {
    let s = Scratch::new("takeonly");
    take_over(&s.dir, &s.base, Path::new(r"C:\dev\rexplorer.exe")).unwrap();
    assert!(s.dir.join(TAKEOVER).is_file() && !is_installed(&s.dir));
    assert!(
        recorded(&s.dir).iter().any(|l| l.ends_with(r"Folder\shell\open\command")),
        "{:?}",
        recorded(&s.dir)
    );
    // Uninstall still gives back, and reports success since something was undone.
    uninstall(&s.dir, &s.base).unwrap();
    assert_eq!(s.registry(), Vec::<String>::new());
    assert!(!key_exists(&s.root), "the scratch registry root is gone");
    assert!(!s.dir.exists(), "the install dir is gone");
    if s.parent_removable() {
        assert!(
            !s.dir.parent().unwrap().exists(),
            "the parent below LOCALAPPDATA is gone"
        );
    }
}

/// scripts/restore-explorer.ps1 works without the exe or its records, from its own copy of `known_keys`.
#[test]
fn restore_script_knows_every_key() {
    let script = include_str!("../../../scripts/restore-explorer.ps1");
    for k in known_keys("BASE") {
        let rel = k.strip_prefix(r"BASE\").unwrap();
        assert!(
            script.contains(&format!("'{rel}'")),
            "restore-explorer.ps1 misses '{rel}'"
        );
    }
    for name in [RECORD, TAKEOVER, START_LNK, DESKTOP_LNK] {
        assert!(script.contains(name), "restore-explorer.ps1 misses {name}");
    }
    assert!(
        script.contains(&format!("'{}'", crate::jumplist::APP_ID)),
        "restore-explorer.ps1 misses the jump list's app id"
    );
}

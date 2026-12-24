use super::*;

struct Scratch(PathBuf);
impl Scratch {
    fn new(label: &str) -> Self {
        let p =
            std::env::temp_dir().join(format!("filebox-migration-{label}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir(&p).unwrap();
        Self(p)
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn imports_only_profile_data_once_and_keeps_source() {
    let s = Scratch::new("copy");
    let legacy = s.0.join(LEGACY);
    fs::create_dir_all(legacy.join("themes")).unwrap();
    fs::create_dir_all(legacy.join("icons").join("default")).unwrap();
    fs::create_dir_all(legacy.join("lang")).unwrap();
    for (name, bytes) in [
        ("settings.ini", "profile=test"),
        ("folders.txt", "folder"),
        ("tags.txt", "tag"),
        ("visits-ab.txt", "history"),
        ("known_hosts", "host"),
        ("themes/test.ini", "theme"),
        ("icons/default/file.png", "icon"),
        ("lang/zh.ini", "lang"),
        ("context-menu.ini", "context"),
        ("install.txt", "not a configuration"),
        ("crash-count.txt", "not a configuration"),
        ("filebox.exe", "not a configuration"),
        ("filebox.log", "not a configuration"),
    ] {
        fs::write(legacy.join(name), bytes).unwrap();
    }
    assert!(migrate_at(&s.0).unwrap());
    let dest = s.0.join(crate::PRODUCT_DIR);
    for n in [
        "settings.ini",
        "folders.txt",
        "tags.txt",
        "visits-ab.txt",
        "known_hosts",
        "themes/test.ini",
        "icons/default/file.png",
        "lang/zh.ini",
        "context-menu.ini",
    ] {
        assert_eq!(
            fs::read(legacy.join(n)).unwrap(),
            fs::read(dest.join(n)).unwrap()
        );
    }
    for n in ["install.txt", "crash-count.txt", "filebox.exe", "filebox.log"] {
        assert!(legacy.join(n).is_file() && !dest.join(n).exists());
    }
    fs::write(dest.join("settings.ini"), "new").unwrap();
    assert!(!migrate_at(&s.0).unwrap());
    assert_eq!(
        fs::read_to_string(dest.join("settings.ini")).unwrap(),
        "new"
    );
    assert_eq!(
        fs::read_to_string(legacy.join("settings.ini")).unwrap(),
        "profile=test"
    );
}

#[test]
fn budget_failure_never_publishes_partial_profile() {
    let s = Scratch::new("budget");
    let old = s.0.join(LEGACY);
    fs::create_dir(&old).unwrap();
    fs::write(old.join("settings.ini"), "old").unwrap();
    File::create(old.join("tags.txt")).unwrap().set_len(MAX_FILE + 1).unwrap();
    assert!(migrate_at(&s.0).is_err());
    assert!(!s.0.join(crate::PRODUCT_DIR).exists());
    assert!(old.join("tags.txt").is_file());
    assert_eq!(fs::read_dir(&s.0).unwrap().count(), 1);
}

#[test]
fn existing_destination_is_never_overwritten() {
    let s = Scratch::new("keep");
    fs::create_dir(s.0.join(crate::PRODUCT_DIR)).unwrap();
    fs::create_dir(s.0.join(LEGACY)).unwrap();
    fs::write(s.0.join(LEGACY).join("tags.txt"), "old").unwrap();
    assert!(!migrate_at(&s.0).unwrap());
    assert!(!s.0.join(crate::PRODUCT_DIR).join("tags.txt").exists());
}

#[cfg(unix)]
#[test]
fn linked_profile_file_is_refused_without_publishing() {
    let s = Scratch::new("link");
    let old = s.0.join(LEGACY);
    fs::create_dir(&old).unwrap();
    let elsewhere = s.0.join("elsewhere");
    fs::write(&elsewhere, "do not import").unwrap();
    std::os::unix::fs::symlink(&elsewhere, old.join("tags.txt")).unwrap();
    assert!(migrate_at(&s.0).is_err());
    assert!(!s.0.join(crate::PRODUCT_DIR).exists());
    assert_eq!(fs::read_to_string(elsewhere).unwrap(), "do not import");
}

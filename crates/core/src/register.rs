//! Make rexplorer the handler for opening folders, via per-user overrides only.
//!
//! `register` writes five command keys: for each of `Folder`, `Directory` and `Drive`,
//! `HKCU\<base>\<class>\shell\open\command` = `"<exe>" "%1"`, and for the File Explorer CLSID (Win+E, the taskbar
//! icon, Start's File Explorer) `HKCU\<base>\CLSID\{52205fd8-...}\shell\{open,opennewwindow}\command` = `"<exe>"`
//! (those verbs carry no argument). Each also gets an empty `DelegateExecute` string, which stops the shell from
//! using Explorer's DelegateExecute handler. HKLM is never touched. `unregister` deletes the command keys that
//! still launch rexplorer, and the keys left empty above them up to `<base>`. These are the unjournaled building
//! blocks: `--register` / `--unregister` go through install.rs (`take_over` / `give_back`), which journals them.
use std::path::Path;

use windows::Win32::Foundation::{E_FAIL, ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND};
use windows::Win32::System::Registry::{
    HKEY,
    HKEY_CURRENT_USER,
    KEY_READ,
    REG_DWORD,
    REG_EXPAND_SZ,
    REG_SZ,
    REG_VALUE_TYPE,
    RRF_NOEXPAND,
    RRF_RT_ANY,
    RRF_RT_REG_SZ,
    RegCloseKey,
    RegDeleteKeyValueW,
    RegGetValueW,
    RegOpenKeyExW,
    RegQueryInfoKeyW,
    RegSetKeyValueW,
};
use windows::Win32::UI::Shell::{
    SHCNE_ASSOCCHANGED,
    SHCNF_IDLIST,
    SHChangeNotify,
    SHDeleteEmptyKeyW,
};
use windows::core::{Error, HSTRING, PCWSTR, Result, w};

use crate::i18n::trf;

/// Shell classes whose `open` verb is overridden.
pub const CLASSES: [&str; 3] = ["Folder", "Directory", "Drive"];
/// The real per-user classes key, relative to HKCU.
pub const REAL_BASE: &str = r"Software\Classes";
/// File Explorer: Win+E, the taskbar icon and Start's "File Explorer" open it through these verbs.
pub const EXPLORER_CLSID: &str = "{52205fd8-5dfb-447d-801a-d0b52f2e83e1}";
const CLSID_VERBS: [&str; 2] = ["open", "opennewwindow"];

fn command_key(base: &str, class: &str) -> HSTRING {
    HSTRING::from(format!(r"{base}\{class}\shell\open\command"))
}

/// The five command keys `register` writes, each with whether its command takes the `%1` argument.
pub fn command_keys(base: &str) -> Vec<(HSTRING, bool)> {
    let classes = CLASSES.iter().map(|c| (command_key(base, c), true));
    let verbs = CLSID_VERBS.iter().map(|v| {
        (
            HSTRING::from(format!(r"{base}\CLSID\{EXPLORER_CLSID}\shell\{v}\command")),
            false,
        )
    });
    classes.chain(verbs).collect()
}

/// True when a command or path value names a file whose name starts with `rexplorer` and ends in `.exe` (ours to
/// replace or remove: 0.1.4 to 0.2.0 registered the exe they ran from, such as `rexplorer (1).exe`), not merely a
/// name containing it such as `BetterExplorer.exe`. It is the regex `(^|[\\/"])rexplorer[^\\/"]*\.exe($|["\s])`,
/// case-insensitive, as restore-explorer.ps1's `Test-Ours` has it.
pub(crate) fn is_ours(value: &str) -> bool {
    let v = value.to_lowercase();
    v.match_indices("rexplorer").any(|(i, m)| {
        let tail = &v[i + m.len()..];
        let name = &tail[..tail.find(['\\', '/', '"']).unwrap_or(tail.len())];
        v[..i].chars().next_back().is_none_or(|c| matches!(c, '\\' | '/' | '"'))
            && name.match_indices(".exe").any(|(k, _)| {
                tail[k + 4..].chars().next().is_none_or(|c| c == '"' || c.is_whitespace())
            })
    })
}

pub(crate) fn key_exists(key: &str) -> bool {
    let mut h = HKEY::default();
    let ok = unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            &HSTRING::from(key),
            None,
            KEY_READ,
            &mut h,
        )
    }
    .is_ok();
    if ok {
        let _ = unsafe { RegCloseKey(h) };
    }
    ok
}

/// Deletes `key` if it has neither values nor subkeys; false when it is not empty or missing.
pub(crate) fn delete_empty(key: &str) -> bool {
    unsafe { SHDeleteEmptyKeyW(HKEY_CURRENT_USER, &HSTRING::from(key)) }.is_ok()
}

/// True when `key` has any value or subkey.
fn has_content(key: &HSTRING) -> bool {
    let mut h = HKEY::default();
    if unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, key, None, KEY_READ, &mut h) }.is_err() {
        return false;
    }
    let (mut subkeys, mut values) = (0u32, 0u32);
    let ok = unsafe {
        RegQueryInfoKeyW(
            h,
            None,
            None,
            None,
            Some(&mut subkeys),
            None,
            None,
            Some(&mut values),
            None,
            None,
            None,
            None,
        )
    }
    .is_ok();
    let _ = unsafe { RegCloseKey(h) };
    !ok || subkeys + values > 0
}

/// A key that holds anything but a default value naming rexplorer.exe is another program's.
pub(crate) fn is_foreign(key: &HSTRING) -> bool {
    !read_default(key).is_some_and(|v| is_ours(&v)) && has_content(key)
}

/// Deletes the values rexplorer writes (default, `DelegateExecute`, App Paths' `Path`) and then the key if that
/// leaves it empty, so values another program added survive. Ok(false) when the key was left alone as foreign.
pub(crate) fn remove_if_ours(key: &HSTRING) -> Result<bool> {
    if is_foreign(key) {
        return Ok(false);
    }
    for name in [PCWSTR::null(), w!("DelegateExecute"), w!("Path")] {
        delete_value(key, name)?;
    }
    delete_empty(&key.to_string_lossy());
    Ok(true)
}

/// Default value of `HKCU\key`, or None if the key or value is missing.
pub(crate) fn read_default(key: &HSTRING) -> Option<String> {
    read_sz(key, PCWSTR::null())
}

/// The `name` value of `HKCU\key` (null or "" is the default value), or None if the key or value is missing.
pub(crate) fn read_sz(key: &HSTRING, name: PCWSTR) -> Option<String> {
    let mut cb = 0u32;
    unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            key,
            name,
            RRF_RT_REG_SZ,
            None,
            None,
            Some(&mut cb),
        )
    }
    .ok()
    .ok()?;
    let mut buf = vec![0u16; cb as usize / 2 + 1];
    unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            key,
            name,
            RRF_RT_REG_SZ,
            None,
            Some(buf.as_mut_ptr().cast()),
            Some(&mut cb),
        )
    }
    .ok()
    .ok()?;
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    Some(String::from_utf16_lossy(&buf[..len]))
}

/// REG_SZ write; cbdata counts bytes including the terminating NUL.
pub(crate) fn set_sz(key: &HSTRING, name: PCWSTR, value: &str) -> Result<()> {
    let (ty, data) = sz(value);
    set_raw(key, name, ty, &data)
}

/// A REG_SZ value as (type, bytes with the terminating NUL), for `set_raw`.
pub(crate) fn sz(value: &str) -> (u32, Vec<u8>) {
    (
        REG_SZ.0,
        value.encode_utf16().chain(Some(0)).flat_map(u16::to_le_bytes).collect(),
    )
}

/// A REG_DWORD value as (type, bytes), for `set_raw`.
pub(crate) fn dword(value: u32) -> (u32, Vec<u8>) {
    (REG_DWORD.0, value.to_le_bytes().to_vec())
}

/// Writes `data` of registry type `ty` as the `name` value of `HKCU\key`, creating the key.
pub(crate) fn set_raw(key: &HSTRING, name: PCWSTR, ty: u32, data: &[u8]) -> Result<()> {
    unsafe {
        RegSetKeyValueW(
            HKEY_CURRENT_USER,
            key,
            name,
            ty,
            Some(data.as_ptr().cast()),
            data.len() as u32,
        )
    }
    .ok()
}

/// The `name` value of `HKCU\key` as it is stored, (type, bytes), so any type can be put back; None when missing.
pub(crate) fn read_raw(key: &HSTRING, name: PCWSTR) -> Option<(u32, Vec<u8>)> {
    let (mut ty, mut cb) = (REG_VALUE_TYPE::default(), 0u32);
    let flags = RRF_RT_ANY | RRF_NOEXPAND;
    unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            key,
            name,
            flags,
            Some(&mut ty),
            None,
            Some(&mut cb),
        )
    }
    .ok()
    .ok()?;
    let mut buf = vec![0u8; cb as usize];
    let data = if buf.is_empty() {
        None
    } else {
        Some(buf.as_mut_ptr().cast())
    };
    unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            key,
            name,
            flags,
            Some(&mut ty),
            data,
            Some(&mut cb),
        )
    }
    .ok()
    .ok()?;
    buf.truncate(cb as usize);
    Some((ty.0, buf))
}

/// A raw value as text for a message: the string of a REG_SZ / REG_EXPAND_SZ, the number of a REG_DWORD.
pub(crate) fn show_raw(ty: u32, data: &[u8]) -> String {
    match ty {
        t if t == REG_DWORD.0 && data.len() == 4 => {
            u32::from_le_bytes([data[0], data[1], data[2], data[3]]).to_string()
        }
        t if t == REG_SZ.0 || t == REG_EXPAND_SZ.0 => {
            let w: Vec<u16> = data
                .as_chunks::<2>()
                .0
                .iter()
                .map(|c| u16::from_le_bytes(*c))
                .take_while(|&c| c != 0)
                .collect();
            String::from_utf16_lossy(&w)
        }
        _ => format!("<{} bytes>", data.len()),
    }
}

/// Deletes the `name` value of `HKCU\key`; a missing key or value is not an error.
pub(crate) fn delete_value(key: &HSTRING, name: PCWSTR) -> Result<()> {
    let err = unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, key, name) };
    if err == ERROR_FILE_NOT_FOUND || err == ERROR_PATH_NOT_FOUND {
        Ok(())
    } else {
        err.ok()
    }
}

pub(crate) fn notify() {
    unsafe { SHChangeNotify(SHCNE_ASSOCCHANGED, SHCNF_IDLIST, None, None) };
}

/// The first command key holding another program's override, if any.
pub fn foreign_override(base: &str) -> Option<HSTRING> {
    command_keys(base).into_iter().map(|(k, _)| k).find(is_foreign)
}

/// Point the folder open verbs and File Explorer's verbs at `exe`. Refuses (writing nothing) if another
/// program's override already exists.
pub fn register(base: &str, exe: &Path) -> Result<()> {
    if let Some(key) = foreign_override(base) {
        return Err(Error::new(
            E_FAIL,
            trf("reg.override_exists", &[("key", &key.display())]),
        ));
    }
    for (key, name, value) in writes(base, exe) {
        set_sz(&key, PCWSTR(HSTRING::from(name).as_ptr()), &value)?;
    }
    notify();
    Ok(())
}

/// The values `register` writes for `exe`: (key, value name with "" for the default value, data).
pub(crate) fn writes(base: &str, exe: &Path) -> Vec<(HSTRING, &'static str, String)> {
    let mut v = vec![];
    for (key, arg) in command_keys(base) {
        let cmd = if arg {
            format!("\"{}\" \"%1\"", exe.display())
        } else {
            format!("\"{}\"", exe.display())
        };
        v.push((key.clone(), "", cmd));
        v.push((key, "DelegateExecute", String::new()));
    }
    v
}

/// Remove the overrides written by `register`, leaving another program's in place, and the keys left empty
/// above them (never `base` itself).
pub fn unregister(base: &str) -> Result<()> {
    for (key, _) in command_keys(base) {
        if remove_if_ours(&key)? {
            let mut k = key.to_string_lossy();
            while let Some((parent, _)) = k.rsplit_once('\\') {
                if parent.len() <= base.len() || !delete_empty(parent) {
                    break;
                }
                k = parent.to_string();
            }
        }
    }
    notify();
    Ok(())
}

/// True if the Folder open command currently launches `exe`.
pub fn is_registered(base: &str, exe: &Path) -> bool {
    read_default(&command_key(base, "Folder"))
        .is_some_and(|v| v.to_lowercase().contains(&exe.display().to_string().to_lowercase()))
}

#[cfg(test)]
mod tests {
    use windows::Win32::System::Registry::RegDeleteTreeW;

    use super::*;

    fn test_base(tag: &str) -> (String, HSTRING) {
        let root = format!(r"Software\rexplorer-test-{}-{tag}", std::process::id());
        (format!(r"{root}\Classes"), HSTRING::from(root))
    }

    fn cleanup(root: &HSTRING) {
        let _ = unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, root) };
    }

    #[test]
    fn register_and_unregister_under_test_base() {
        let (base, root) = test_base("a");
        let exe = Path::new(r"C:\x\rexplorer.exe");
        register(&base, exe).unwrap();
        assert!(is_registered(&base, exe));
        assert_eq!(
            read_default(&command_key(&base, "Directory")).as_deref(),
            Some(r#""C:\x\rexplorer.exe" "%1""#)
        );
        let verb = HSTRING::from(format!(
            r"{base}\CLSID\{EXPLORER_CLSID}\shell\opennewwindow\command"
        ));
        assert_eq!(
            read_default(&verb).as_deref(),
            Some(r#""C:\x\rexplorer.exe""#)
        );
        unregister(&base).unwrap();
        assert!(!is_registered(&base, exe));
        // The keys emptied above the commands go too; the base stays.
        assert!(!key_exists(&format!(r"{base}\CLSID")) && !key_exists(&format!(r"{base}\Folder")));
        assert!(key_exists(&base));
        cleanup(&root);
    }

    #[test]
    fn register_refuses_foreign_override() {
        let (base, root) = test_base("b");
        set_sz(
            &command_key(&base, "Folder"),
            PCWSTR::null(),
            r"C:\other.exe %1",
        )
        .unwrap();
        assert!(register(&base, Path::new(r"C:\x\rexplorer.exe")).is_err());
        assert!(read_default(&command_key(&base, "Directory")).is_none());
        cleanup(&root);
    }

    #[test]
    fn register_refuses_a_key_with_only_other_values() {
        let (base, root) = test_base("d");
        let key = command_key(&base, "Folder");
        set_sz(&key, w!("DelegateExecute"), "{GUID}").unwrap();
        assert!(register(&base, Path::new(r"C:\x\rexplorer.exe")).is_err());
        assert!(read_default(&command_key(&base, "Directory")).is_none());
        // Unregister must not delete a key that is not ours.
        unregister(&base).unwrap();
        assert!(key_exists(&format!(r"{base}\Folder\shell\open\command")));
        cleanup(&root);
    }

    #[test]
    fn unregister_keeps_other_values_in_our_key() {
        let (base, root) = test_base("e");
        let exe = Path::new(r"C:\x\rexplorer.exe");
        register(&base, exe).unwrap();
        let key = command_key(&base, "Folder");
        set_sz(&key, w!("Extra"), "keep").unwrap();
        unregister(&base).unwrap();
        assert!(read_default(&key).is_none());
        assert!(key_exists(&format!(r"{base}\Folder\shell\open\command")));
        cleanup(&root);
    }

    #[test]
    fn raw_values_round_trip_any_type() {
        let (base, root) = test_base("raw");
        let key = HSTRING::from(format!(r"{base}\k"));
        let (ty, data) = dword(1);
        set_raw(&key, w!("NoModify"), ty, &data).unwrap();
        assert_eq!(read_raw(&key, w!("NoModify")), Some(dword(1)));
        assert_eq!(
            read_sz(&key, w!("NoModify")),
            None,
            "a DWORD is not read as a string"
        );
        set_sz(&key, w!("Name"), "rexplorer").unwrap();
        assert_eq!(read_raw(&key, w!("Name")), Some(sz("rexplorer")));
        let (t, d) = read_raw(&key, w!("Name")).unwrap();
        assert_eq!(
            (show_raw(t, &d), show_raw(ty, &data)),
            ("rexplorer".to_string(), "1".to_string())
        );
        set_raw(&key, w!("Empty"), REG_SZ.0, &[]).unwrap();
        assert!(
            read_raw(&key, w!("Empty"))
                .is_some_and(|(t, d)| t == REG_SZ.0 && show_raw(t, &d).is_empty())
        );
        delete_value(&key, w!("NoModify")).unwrap();
        delete_value(&key, w!("NoModify")).unwrap();
        assert_eq!(read_raw(&key, w!("NoModify")), None);
        delete_value(&HSTRING::from(format!(r"{base}\missing")), w!("x")).unwrap();
        cleanup(&root);
    }

    #[test]
    fn is_ours_needs_a_rexplorer_exe_file() {
        let exe = Path::new(r"C:\Users\u\AppData\Local\Programs\rexplorer\rexplorer.exe");
        let mut ours: Vec<String> = writes(REAL_BASE, exe)
            .into_iter()
            .map(|(_, _, v)| v)
            .filter(|v| !v.is_empty())
            .collect();
        // App Paths' default and DisplayIcon (bare path), UninstallString, and other spellings of a path to it.
        let e = exe.display();
        ours.extend([e.to_string(), format!(r#""{e}" --uninstall --quiet"#), format!("{e} %1")]);
        ours.extend([r"C:/x/REXPLORER.EXE", "rexplorer.exe"].map(String::from));
        // An exe registered under the name it was downloaded as.
        ours.extend(
            [
                r#""C:\Users\u\Downloads\rexplorer (1).exe" "%1""#,
                r"C:\x\rexplorer-0.2.0.exe",
                r"C:\x\rexplorer-1.1.0-x64.exe",
            ]
            .map(String::from),
        );
        for v in &ours {
            assert!(is_ours(v), "{v}");
        }
        for v in [
            r#""C:\Program Files\BetterExplorer\BetterExplorer.exe" "%1""#,
            r"C:\x\myrexplorer.exe",
            r"C:\rexplorer-old\other.exe",
            r"C:\rexplorer\rexplorer.exe.bak",
            r"C:\x\rexplorer.cmd",
            "rexplorer",
            "",
        ] {
            assert!(!is_ours(v), "{v}");
        }
    }

    #[test]
    fn unregister_leaves_foreign_overrides() {
        let (base, root) = test_base("c");
        let exe = Path::new(r"C:\x\rexplorer.exe");
        register(&base, exe).unwrap();
        let drive = command_key(&base, "Drive");
        set_sz(&drive, PCWSTR::null(), r"C:\other.exe %1").unwrap();
        unregister(&base).unwrap();
        assert!(!is_registered(&base, exe));
        assert_eq!(read_default(&drive).as_deref(), Some(r"C:\other.exe %1"));
        cleanup(&root);
    }
}

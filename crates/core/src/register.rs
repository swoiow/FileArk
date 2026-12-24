//! Make filebox the handler for opening folders, via per-user overrides only.
//!
//! `register` writes five command keys: for each of `Folder`, `Directory` and `Drive`,
//! `HKCU\<base>\<class>\shell\open\command` = `"<exe>" "%1"`, and for the File Explorer CLSID (Win+E, the taskbar
//! icon, Start's File Explorer) `HKCU\<base>\CLSID\{52205fd8-...}\shell\{open,opennewwindow}\command` = `"<exe>"`
//! (those verbs carry no argument). Each also gets an empty `DelegateExecute` string, which stops the shell from
//! using Explorer's DelegateExecute handler. HKLM is never touched. `unregister` deletes the command keys that
//! still launch filebox, and the keys left empty above them up to `<base>`. These are the unjournaled building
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

/// Only the first executable in a command or bare App Paths value is
/// Filebox-owned, and only under its installed basename. The retired product,
/// downloaded setup names and unrelated commands remain foreign.
pub(crate) fn is_ours(value: &str) -> bool {
    let value = value.trim().to_ascii_lowercase();
    let exe = if let Some(quoted) = value.strip_prefix('"') {
        quoted.split_once('"').map(|(name, _)| name)
    } else {
        value.match_indices(".exe").find_map(|(i, _)| {
            let end = i + 4;
            value[end..]
                .chars()
                .next()
                .is_none_or(char::is_whitespace)
                .then_some(&value[..end])
        })
    };
    exe.is_some_and(|path| {
        let rooted = path.starts_with(r"\\")
            || (path.as_bytes().get(1) == Some(&b':')
                && path.as_bytes().get(2).is_some_and(|c| matches!(c, b'\\' | b'/')));
        path == crate::PRODUCT_EXE
            || (rooted && path.rsplit(['\\', '/']).next() == Some(crate::PRODUCT_EXE))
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

/// A key that holds anything but a default value naming filebox.exe is another program's.
pub(crate) fn is_foreign(key: &HSTRING) -> bool {
    !read_default(key).is_some_and(|v| is_ours(&v)) && has_content(key)
}

/// Deletes the values filebox writes (default, `DelegateExecute`, App Paths' `Path`) and then the key if that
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
#[path = "register_tests.rs"]
mod tests;

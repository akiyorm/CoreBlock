use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::ptr;

use coreblock_core::config::{ConfigStore, PolicyBackup, PolicyEntry};
use windows_sys::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};
use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
    HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ, KEY_WOW64_64KEY, KEY_WRITE, REG_DWORD,
    REG_OPTION_NON_VOLATILE, REG_SZ, REG_VALUE_TYPE,
};

const CHROMIUM_PATHS: &[&str] = &[
    r"SOFTWARE\Policies\Google\Chrome",
    r"SOFTWARE\Policies\Microsoft\Edge",
    r"SOFTWARE\Policies\BraveSoftware\Brave",
    r"SOFTWARE\Policies\Chromium",
];

const FIREFOX_PATH: &str = r"SOFTWARE\Policies\Mozilla\Firefox";
const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";

#[derive(Clone)]
enum Value {
    Sz(String),
    Dword(u32),
}

#[derive(Clone)]
struct Target {
    key_path: String,
    name: String,
    value: Value,
}

struct Key(HKEY);

impl Drop for Key {
    fn drop(&mut self) {
        unsafe {
            RegCloseKey(self.0);
        }
    }
}

fn wide(value: &str) -> Vec<u16> {
    OsStr::new(value)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

fn create_single(root: HKEY, path: &str) -> Result<Key, String> {
    let path_w = wide(path);
    let mut handle: HKEY = ptr::null_mut();
    let rc = unsafe {
        RegCreateKeyExW(
            root,
            path_w.as_ptr(),
            0,
            ptr::null(),
            REG_OPTION_NON_VOLATILE,
            KEY_READ | KEY_WRITE | KEY_WOW64_64KEY,
            ptr::null(),
            &mut handle,
            ptr::null_mut(),
        )
    };
    if rc != ERROR_SUCCESS {
        return Err(format!(
            "Cannot open Registry key {path}: {rc}. Administrator access is required."
        ));
    }
    Ok(Key(handle))
}

fn open_key(root: HKEY, path: &str, access: u32) -> Result<Option<Key>, String> {
    let path_w = wide(path);
    let mut handle: HKEY = ptr::null_mut();
    let rc = unsafe {
        RegOpenKeyExW(
            root,
            path_w.as_ptr(),
            0,
            access | KEY_WOW64_64KEY,
            &mut handle,
        )
    };
    if rc == ERROR_SUCCESS {
        Ok(Some(Key(handle)))
    } else if rc == ERROR_FILE_NOT_FOUND
        || rc == windows_sys::Win32::Foundation::ERROR_PATH_NOT_FOUND
    {
        Ok(None)
    } else {
        Err(format!("Cannot open {path}: Windows error {rc}"))
    }
}

fn read_raw(
    root: HKEY,
    path: &str,
    name: &str,
) -> Result<Option<(REG_VALUE_TYPE, Vec<u8>)>, String> {
    let Some(key) = open_key(root, path, KEY_READ)? else {
        return Ok(None);
    };
    let name_w = wide(name);
    let mut kind: REG_VALUE_TYPE = 0;
    let mut size: u32 = 0;
    let rc = unsafe {
        RegQueryValueExW(
            key.0,
            name_w.as_ptr(),
            ptr::null(),
            &mut kind,
            ptr::null_mut(),
            &mut size,
        )
    };
    if rc == ERROR_FILE_NOT_FOUND {
        return Ok(None);
    }
    if rc != ERROR_SUCCESS {
        return Err(format!("Cannot query {path}/{name}: {rc}"));
    }
    let mut data = vec![0u8; size as usize];
    let rc = unsafe {
        RegQueryValueExW(
            key.0,
            name_w.as_ptr(),
            ptr::null(),
            &mut kind,
            data.as_mut_ptr(),
            &mut size,
        )
    };
    if rc != ERROR_SUCCESS {
        return Err(format!("Cannot read {path}/{name}: {rc}"));
    }
    data.truncate(size as usize);
    Ok(Some((kind, data)))
}

fn set_sz(root: HKEY, path: &str, name: &str, value: &str) -> Result<(), String> {
    let key = create_single(root, path)?;
    let name_w = wide(name);
    let data: Vec<u16> = OsStr::new(value)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let bytes = unsafe {
        std::slice::from_raw_parts(
            data.as_ptr() as *const u8,
            data.len() * std::mem::size_of::<u16>(),
        )
    };
    let rc = unsafe {
        RegSetValueExW(
            key.0,
            name_w.as_ptr(),
            0,
            REG_SZ,
            bytes.as_ptr(),
            bytes.len() as u32,
        )
    };
    if rc != ERROR_SUCCESS {
        return Err(format!("Cannot write {path}\\{name}: {rc}"));
    }
    Ok(())
}

fn set_dword(root: HKEY, path: &str, name: &str, value: u32) -> Result<(), String> {
    let key = create_single(root, path)?;
    let name_w = wide(name);
    let bytes = value.to_le_bytes();
    let rc = unsafe {
        RegSetValueExW(
            key.0,
            name_w.as_ptr(),
            0,
            REG_DWORD,
            bytes.as_ptr(),
            bytes.len() as u32,
        )
    };
    if rc != ERROR_SUCCESS {
        return Err(format!("Cannot write {path}\\{name}: {rc}"));
    }
    Ok(())
}

fn delete_value(root: HKEY, path: &str, name: &str) -> Result<(), String> {
    let Some(key) = open_key(
        root,
        path,
        windows_sys::Win32::System::Registry::KEY_SET_VALUE,
    )?
    else {
        return Ok(());
    };
    let name_w = wide(name);
    let rc = unsafe { RegDeleteValueW(key.0, name_w.as_ptr()) };
    if rc == ERROR_SUCCESS || rc == ERROR_FILE_NOT_FOUND {
        Ok(())
    } else {
        Err(format!("Cannot delete {path}\\{name}: {rc}"))
    }
}

fn decode_sz(data: &[u8]) -> String {
    let units: Vec<u16> = data
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .take_while(|u| *u != 0)
        .collect();
    String::from_utf16_lossy(&units)
}

fn all_targets(port: u16) -> Vec<Target> {
    let proxy = format!("http://127.0.0.1:{port}");
    let mut targets = Vec::new();

    for path in CHROMIUM_PATHS {
        let mut push = |name: &str, value: Value| {
            targets.push(Target {
                key_path: path.to_string(),
                name: name.to_string(),
                value,
            });
        };
        push("ProxyMode", Value::Sz("fixed_servers".to_string()));
        push("ProxyServer", Value::Sz(proxy.clone()));
        push(
            "ProxyBypassList",
            Value::Sz("localhost,127.0.0.1,[::1]".to_string()),
        );
        push("DnsOverHttpsMode", Value::Sz("off".to_string()));
        push("QuicAllowed", Value::Dword(0));
        push("EncryptedClientHelloEnabled", Value::Dword(0));
    }

    let mut ff = |key_path: String, name: &str, value: Value| {
        targets.push(Target {
            key_path,
            name: name.to_string(),
            value,
        });
    };

    let proxy_key = format!(r"{FIREFOX_PATH}\Proxy");
    ff(proxy_key.clone(), "Mode", Value::Sz("manual".to_string()));
    ff(
        proxy_key.clone(),
        "HTTPProxy",
        Value::Sz(format!("127.0.0.1:{port}")),
    );
    ff(
        proxy_key.clone(),
        "UseHTTPProxyForAllProtocols",
        Value::Dword(1),
    );
    ff(proxy_key, "Locked", Value::Dword(1));

    let dns = format!(r"{FIREFOX_PATH}\DNSOverHTTPS");
    ff(dns.clone(), "Enabled", Value::Dword(0));
    ff(dns, "Locked", Value::Dword(1));
    ff(
        FIREFOX_PATH.into(),
        "DisableEncryptedClientHello",
        Value::Dword(1),
    );
    for pref in [
        "network.proxy.failover_direct",
        "network.proxy.allow_bypass",
        "network.http.http3.enable",
        "network.dns.use_https_rr_as_altsvc",
    ] {
        let key = format!(r"{FIREFOX_PATH}\Preferences\{pref}");
        ff(key.clone(), "Value", Value::Dword(0));
        ff(key.clone(), "Type", Value::Sz("boolean".into()));
        ff(key, "Status", Value::Sz("locked".into()));
    }
    drop(ff);

    targets
}

fn write_target(root: HKEY, target: &Target) -> Result<(), String> {
    match &target.value {
        Value::Sz(value) => set_sz(root, &target.key_path, &target.name, value),
        Value::Dword(value) => set_dword(root, &target.key_path, &target.name, *value),
    }
}

fn is_current(root: HKEY, target: &Target) -> bool {
    let Ok(Some((kind, data))) = read_raw(root, &target.key_path, &target.name) else {
        return false;
    };
    match &target.value {
        Value::Sz(expected) => kind == REG_SZ && decode_sz(&data) == *expected,
        Value::Dword(expected) => {
            kind == REG_DWORD
                && data.len() >= 4
                && u32::from_le_bytes([data[0], data[1], data[2], data[3]]) == *expected
        }
    }
}

fn capture(root: HKEY, targets: &[Target]) -> Result<Vec<PolicyEntry>, String> {
    targets
        .iter()
        .map(|target| {
            let (kind, value) = match read_raw(root, &target.key_path, &target.name)? {
                Some((kind, bytes)) => (format!("raw:{kind}"), Some(hex::encode(bytes))),
                None => ("absent".to_string(), None),
            };
            Ok(PolicyEntry {
                path: target.key_path.clone(),
                name: target.name.clone(),
                kind,
                value,
            })
        })
        .collect()
}

fn restore_raw(root: HKEY, entry: &PolicyEntry, kind: &str) -> Result<(), String> {
    let kind = kind.parse::<u32>().map_err(|e| e.to_string())?;
    let data = hex::decode(
        entry
            .value
            .as_deref()
            .ok_or("Missing Registry backup data")?,
    )
    .map_err(|e| e.to_string())?;
    let key = create_single(root, &entry.path)?;
    let rc = unsafe {
        RegSetValueExW(
            key.0,
            wide(&entry.name).as_ptr(),
            0,
            kind,
            data.as_ptr(),
            data.len() as u32,
        )
    };
    if rc == ERROR_SUCCESS {
        Ok(())
    } else {
        Err(format!("Cannot restore {}: {rc}", entry.name))
    }
}

/// Tarayıcı politikalarını uygular; ilk çağrıda mevcut değerleri yedekler.
pub fn ensure(store: &mut ConfigStore) -> Result<(), String> {
    ensure_in(HKEY_LOCAL_MACHINE, store)
}

fn ensure_in(root: HKEY, store: &mut ConfigStore) -> Result<(), String> {
    let port = store.config().proxy_port;
    let targets = all_targets(port);

    let known = &store.config().policies.entries;
    let missing: Vec<Target> = targets
        .iter()
        .filter(|t| {
            !known
                .iter()
                .any(|e| e.path == t.key_path && e.name == t.name)
        })
        .cloned()
        .collect();
    if !missing.is_empty() {
        let entries = capture(root, &missing)?;
        let mut absent_keys = std::collections::BTreeSet::new();
        for t in &missing {
            let mut path = t.key_path.as_str();
            while path.starts_with(r"SOFTWARE\Policies\") {
                if open_key(root, path, KEY_READ)?.is_some() {
                    break;
                }
                absent_keys.insert(path.to_owned());
                let Some((parent, _)) = path.rsplit_once('\\') else {
                    break;
                };
                path = parent;
            }
        }
        let backup = &mut store.config_mut().policies;
        backup.applied = true;
        backup.entries.extend(entries);
        backup.created_keys.extend(absent_keys);
        backup.created_keys.sort();
        backup.created_keys.dedup();
        store
            .save()
            .map_err(|e| format!("Cannot persist policy backup: {e}"))?;
    }

    let mut first_error = None;
    for target in &targets {
        if is_current(root, target) {
            continue;
        }
        if let Err(err) = write_target(root, target) {
            if first_error.is_none() {
                first_error = Some(err);
            }
        }
    }
    match first_error {
        Some(err) => Err(err),
        None => Ok(()),
    }
}

/// Kurulumdan önceki değerleri geri yazar.
pub fn restore(store: &mut ConfigStore) -> Result<(), String> {
    restore_in(HKEY_LOCAL_MACHINE, store)
}

fn restore_in(root: HKEY, store: &mut ConfigStore) -> Result<(), String> {
    let backup = store.config().policies.clone();
    if !backup.applied {
        return Ok(());
    }
    restore_entries(root, &backup.entries)?;
    for path in backup.created_keys.iter().rev() {
        remove_empty_key(root, path)?;
    }
    store.config_mut().policies = PolicyBackup::default();
    store
        .save()
        .map_err(|e| format!("Cannot persist policy restore: {e}"))
}

fn remove_empty_key(root: HKEY, path: &str) -> Result<(), String> {
    use windows_sys::Win32::System::Registry::{RegDeleteKeyExW, RegQueryInfoKeyW};
    let Some(key) = open_key(root, path, KEY_READ)? else {
        return Ok(());
    };
    let (mut children, mut values) = (0, 0);
    let rc = unsafe {
        RegQueryInfoKeyW(
            key.0,
            ptr::null_mut(),
            ptr::null_mut(),
            ptr::null(),
            &mut children,
            ptr::null_mut(),
            ptr::null_mut(),
            &mut values,
            ptr::null_mut(),
            ptr::null_mut(),
            ptr::null_mut(),
            ptr::null_mut(),
        )
    };
    if rc != ERROR_SUCCESS {
        return Err(format!("Cannot inspect restored key {path}: {rc}"));
    }
    if children != 0 || values != 0 {
        return Ok(());
    }
    drop(key);
    let rc = unsafe { RegDeleteKeyExW(root, wide(path).as_ptr(), KEY_WOW64_64KEY, 0) };
    if rc == ERROR_SUCCESS || rc == ERROR_FILE_NOT_FOUND {
        Ok(())
    } else {
        Err(format!("Cannot remove empty key {path}: {rc}"))
    }
}

fn restore_entries(root: HKEY, entries: &[PolicyEntry]) -> Result<(), String> {
    let mut first_error = None;
    for entry in entries {
        let result = match entry.kind.as_str() {
            "sz" => set_sz(
                root,
                &entry.path,
                &entry.name,
                entry.value.as_deref().unwrap_or(""),
            ),
            "dword" => {
                let value = entry
                    .value
                    .as_deref()
                    .and_then(|v| v.parse::<u32>().ok())
                    .ok_or_else(|| format!("Invalid DWORD backup for {}", entry.name))?;
                set_dword(root, &entry.path, &entry.name, value)
            }
            "absent" => delete_value(root, &entry.path, &entry.name),
            kind if kind.starts_with("raw:") => restore_raw(root, entry, &kind[4..]),
            _ => Err(format!("Unavailable backup data for {}", entry.name)),
        };
        if let Err(err) = result {
            if first_error.is_none() {
                first_error = Some(err);
            }
        }
    }
    first_error.map_or(Ok(()), Err)
}

/// Oturum açılışında arayüzü başlat (HKCU Run).
pub fn set_run_entry(command: Option<&str>) -> Result<(), String> {
    match command {
        Some(command) => set_sz(HKEY_CURRENT_USER, RUN_KEY, "CoreBlock", command),
        None => delete_value(HKEY_CURRENT_USER, RUN_KEY, "CoreBlock"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn isolated_registry_round_trip_and_delete() {
        let path = format!(r"Software\CoreBlockTest-{}", std::process::id());
        let entry = PolicyEntry {
            path: path.clone(),
            name: "test".into(),
            kind: "raw:3".into(),
            value: Some("00ff00".into()),
        };
        restore_raw(HKEY_CURRENT_USER, &entry, "3").unwrap();
        assert_eq!(
            read_raw(HKEY_CURRENT_USER, &path, "test").unwrap(),
            Some((3, vec![0, 255, 0]))
        );
        let absent = PolicyEntry {
            path: path.clone(),
            name: "test".into(),
            kind: "absent".into(),
            value: None,
        };
        let mut unavailable = absent.clone();
        unavailable.kind = "other".into();
        assert!(restore_entries(HKEY_CURRENT_USER, &[absent.clone(), unavailable]).is_err());
        restore_entries(HKEY_CURRENT_USER, &[absent]).unwrap();
        assert_eq!(read_raw(HKEY_CURRENT_USER, &path, "test").unwrap(), None);
        unsafe {
            windows_sys::Win32::System::Registry::RegDeleteKeyExW(
                HKEY_CURRENT_USER,
                wide(&path).as_ptr(),
                KEY_WOW64_64KEY,
                0,
            );
        }
    }
}

#[cfg(test)]
mod firefox_tests {
    use super::*;
    #[test]
    fn proxy_authority_includes_the_selected_port() {
        let targets = all_targets(19000);
        let t = targets
            .iter()
            .find(|t| t.key_path.starts_with(FIREFOX_PATH) && t.name == "HTTPProxy")
            .unwrap();
        assert!(matches!(&t.value, Value::Sz(s) if s == "127.0.0.1:19000"));
    }
}

#[cfg(test)]
mod lifecycle_tests {
    use super::*;
    #[test]
    fn snapshot_must_commit_and_partial_restore_remains_retryable() {
        let tag = format!("CoreBlockPolicyTest-{}", std::process::id());
        let path = format!(r"Software\{tag}");
        let root = create_single(HKEY_CURRENT_USER, &path).unwrap();
        let dir = std::env::temp_dir().join(tag);
        let mut store = ConfigStore::load_in(&dir).unwrap();
        let chrome = CHROMIUM_PATHS[0];
        set_sz(root.0, chrome, "ProxyMode", "system").unwrap();
        let tmp = dir.join("config.json.tmp");
        std::fs::create_dir(&tmp).unwrap();
        assert!(ensure_in(root.0, &mut store).is_err());
        assert_eq!(
            decode_sz(&read_raw(root.0, chrome, "ProxyMode").unwrap().unwrap().1),
            "system"
        );
        assert!(!store.config().policies.applied);
        std::fs::remove_dir(tmp).unwrap();
        ensure_in(root.0, &mut store).unwrap();
        let saved = store.config().policies.clone();
        assert!(saved.applied);
        store.config_mut().policies.entries.push(PolicyEntry {
            path: chrome.into(),
            name: "legacy".into(),
            kind: "other".into(),
            value: None,
        });
        store.save().unwrap();
        assert!(restore_in(root.0, &mut store).is_err());
        drop(store);
        let mut store = ConfigStore::load_in(&dir).unwrap();
        assert!(store.config().policies.applied);
        store.config_mut().policies = saved;
        restore_in(root.0, &mut store).unwrap();
        assert!(!store.config().policies.applied);
        assert_eq!(
            decode_sz(&read_raw(root.0, chrome, "ProxyMode").unwrap().unwrap().1),
            "system"
        );
        assert!(read_raw(root.0, chrome, "ProxyServer").unwrap().is_none());
        assert!(open_key(root.0, FIREFOX_PATH, KEY_READ).unwrap().is_none());
        drop(store);
        drop(root);
        unsafe {
            windows_sys::Win32::System::Registry::RegDeleteTreeW(
                HKEY_CURRENT_USER,
                wide(&path).as_ptr(),
            );
        }
        std::fs::remove_dir_all(dir).unwrap();
    }
}

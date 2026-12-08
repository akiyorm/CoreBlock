use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::ptr;

use coreblock_core::config::{ConfigStore, PolicyBackup, PolicyEntry};
use windows_sys::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};
use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW,
    RegSetValueExW, HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ, KEY_WOW64_64KEY,
    KEY_WRITE, REG_DWORD, REG_OPTION_NON_VOLATILE, REG_SZ, REG_VALUE_TYPE,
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
            "Kayıt defteri anahtarı açılamadı ({path}), kod {rc}. Yönetici izni gerekli."
        ));
    }
    Ok(Key(handle))
}

/// Ara anahtarları sırayla oluşturur.
fn create_tree(root: HKEY, path: &str) -> Result<(), String> {
    let mut current = String::new();
    for part in path.split('\\') {
        if !current.is_empty() {
            current.push('\\');
        }
        current.push_str(part);
        drop(create_single(root, &current)?);
    }
    Ok(())
}

fn open_key(root: HKEY, path: &str) -> Option<Key> {
    let path_w = wide(path);
    let mut handle: HKEY = ptr::null_mut();
    let rc = unsafe {
        RegOpenKeyExW(
            root,
            path_w.as_ptr(),
            0,
            KEY_READ | KEY_WOW64_64KEY,
            &mut handle,
        )
    };
    if rc == ERROR_SUCCESS {
        Some(Key(handle))
    } else {
        None
    }
}

fn read_raw(root: HKEY, path: &str, name: &str) -> Option<(REG_VALUE_TYPE, Vec<u8>)> {
    let key = open_key(root, path)?;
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
    if rc != ERROR_SUCCESS || size == 0 {
        return None;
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
        return None;
    }
    data.truncate(size as usize);
    Some((kind, data))
}

fn set_sz(root: HKEY, path: &str, name: &str, value: &str) -> Result<(), String> {
    create_tree(root, path)?;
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
        return Err(format!("{path}\\{name} yazılamadı, kod {rc}"));
    }
    Ok(())
}

fn set_dword(root: HKEY, path: &str, name: &str, value: u32) -> Result<(), String> {
    create_tree(root, path)?;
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
        return Err(format!("{path}\\{name} yazılamadı, kod {rc}"));
    }
    Ok(())
}

fn delete_value(root: HKEY, path: &str, name: &str) -> Result<(), String> {
    let Some(key) = open_key(root, path) else {
        return Ok(());
    };
    let name_w = wide(name);
    let rc = unsafe { RegDeleteValueW(key.0, name_w.as_ptr()) };
    if rc == ERROR_SUCCESS || rc == ERROR_FILE_NOT_FOUND {
        Ok(())
    } else {
        Err(format!("{path}\\{name} silinemedi, kod {rc}"))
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
        Value::Sz("127.0.0.1".to_string()),
    );
    ff(proxy_key.clone(), "HTTPProxyPort", Value::Dword(port as u32));
    ff(
        proxy_key.clone(),
        "UseHTTPProxyForAllProtocols",
        Value::Dword(1),
    );
    ff(proxy_key, "Locked", Value::Dword(1));

    let prefs: &[(&str, &str)] = &[
        ("network.proxy.failover_direct", "false"),
        ("network.proxy.allow_bypass", "false"),
        ("network.trr.mode", "5"),
        ("network.http.http3.enable", "false"),
        ("network.dns.echconfig.enabled", "false"),
        ("network.dns.use_https_rr_as_altsvc", "false"),
    ];
    for (pref, value) in prefs {
        let key = format!(r"{FIREFOX_PATH}\Preferences\{pref}");
        ff(key.clone(), "Value", Value::Sz(value.to_string()));
        ff(key, "Status", Value::Sz("locked".to_string()));
    }
    drop(ff);

    targets
}

fn write_target(target: &Target) -> Result<(), String> {
    match &target.value {
        Value::Sz(value) => set_sz(
            HKEY_LOCAL_MACHINE,
            &target.key_path,
            &target.name,
            value,
        ),
        Value::Dword(value) => set_dword(
            HKEY_LOCAL_MACHINE,
            &target.key_path,
            &target.name,
            *value,
        ),
    }
}

fn is_current(target: &Target) -> bool {
    let Some((kind, data)) = read_raw(HKEY_LOCAL_MACHINE, &target.key_path, &target.name) else {
        return false;
    };
    match &target.value {
        Value::Sz(expected) => kind == REG_SZ && decode_sz(&data) == *expected,
        Value::Dword(expected) => {
            kind == REG_DWORD && data.len() >= 4 && u32::from_le_bytes([
                data[0], data[1], data[2], data[3],
            ]) == *expected
        }
    }
}

fn capture(targets: &[Target]) -> Vec<PolicyEntry> {
    targets
        .iter()
        .map(|target| {
            let existing = read_raw(HKEY_LOCAL_MACHINE, &target.key_path, &target.name);
            match existing {
                Some((kind, data)) if kind == REG_SZ => PolicyEntry {
                    path: target.key_path.clone(),
                    name: target.name.clone(),
                    kind: "sz".to_string(),
                    value: Some(decode_sz(&data)),
                },
                Some((kind, data)) if kind == REG_DWORD && data.len() >= 4 => PolicyEntry {
                    path: target.key_path.clone(),
                    name: target.name.clone(),
                    kind: "dword".to_string(),
                    value: Some(
                        u32::from_le_bytes([data[0], data[1], data[2], data[3]]).to_string(),
                    ),
                },
                Some(_) => PolicyEntry {
                    path: target.key_path.clone(),
                    name: target.name.clone(),
                    kind: "other".to_string(),
                    value: None,
                },
                None => PolicyEntry {
                    path: target.key_path.clone(),
                    name: target.name.clone(),
                    kind: "absent".to_string(),
                    value: None,
                },
            }
        })
        .collect()
}

/// Tarayıcı politikalarını uygular; ilk çağrıda mevcut değerleri yedekler.
pub fn ensure(store: &mut ConfigStore) -> Result<(), String> {
    let port = store.config().proxy_port;
    let targets = all_targets(port);

    if !store.config().policies.applied {
        let entries = capture(&targets);
        store.config_mut().policies = PolicyBackup {
            applied: true,
            entries,
        };
        store
            .save()
            .map_err(|e| format!("Politika yedeği kaydedilemedi: {e}"))?;
    }

    let mut first_error = None;
    for target in &targets {
        if is_current(target) {
            continue;
        }
        if let Err(err) = write_target(target) {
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
    let backup = store.config().policies.clone();
    if !backup.applied {
        return Ok(());
    }
    let mut first_error = None;
    for entry in &backup.entries {
        let result = match entry.kind.as_str() {
            "sz" => set_sz(
                HKEY_LOCAL_MACHINE,
                &entry.path,
                &entry.name,
                entry.value.as_deref().unwrap_or(""),
            ),
            "dword" => {
                let value = entry
                    .value
                    .as_deref()
                    .and_then(|v| v.parse::<u32>().ok())
                    .unwrap_or(0);
                set_dword(HKEY_LOCAL_MACHINE, &entry.path, &entry.name, value)
            }
            "absent" => delete_value(HKEY_LOCAL_MACHINE, &entry.path, &entry.name),
            _ => Ok(()),
        };
        if let Err(err) = result {
            if first_error.is_none() {
                first_error = Some(err);
            }
        }
    }
    store.config_mut().policies = PolicyBackup::default();
    store
        .save()
        .map_err(|e| format!("Politika geri yüklemesi kaydedilemedi: {e}"))?;
    match first_error {
        Some(err) => Err(err),
        None => Ok(()),
    }
}

/// Oturum açılışında arayüzü başlat (HKCU Run).
pub fn set_run_entry(command: Option<&str>) -> Result<(), String> {
    match command {
        Some(command) => set_sz(HKEY_CURRENT_USER, RUN_KEY, "CoreBlock", command),
        None => delete_value(HKEY_CURRENT_USER, RUN_KEY, "CoreBlock"),
    }
}

use std::fs;
use std::io;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::crypto;
use crate::domain::{self, DomainSet};
use crate::paths;
use crate::util::{format_duration, unix_now};

pub const CONFIG_VERSION: u32 = 1;
pub const DEFAULT_PROXY_PORT: u16 = 18888;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub version: u32,
    pub proxy_port: u16,
    pub blocked_domains: Vec<String>,
    pub block_text_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub block_text_snapshot: Option<String>,
    pub open_text_on_block: bool,
    pub notify_cooldown_secs: u64,
    pub upstream: Upstream,
    pub lock: Lock,
    pub policies: PolicyBackup,
    #[serde(skip_serializing_if = "is_false")]
    pub policy_suspended: bool,
    pub stats: Stats,
    /// HMAC-SHA256 over the canonical JSON with this field emptied.
    pub signature: String,
}

fn is_false(value: &bool) -> bool {
    !value
}

impl Default for Config {
    fn default() -> Self {
        Self {
            version: CONFIG_VERSION,
            proxy_port: DEFAULT_PROXY_PORT,
            blocked_domains: Vec::new(),
            block_text_path: None,
            open_text_on_block: true,
            block_text_snapshot: None,
            notify_cooldown_secs: 45,
            upstream: Upstream::default(),
            lock: Lock::default(),
            policies: PolicyBackup::default(),
            policy_suspended: false,
            stats: Stats::default(),
            signature: String::new(),
        }
    }
}

impl Config {
    pub fn domain_set(&self) -> DomainSet {
        DomainSet::new(self.blocked_domains.iter().cloned())
    }

    /// Listeye ekler. Zaten varsa `false` döner.
    pub fn add_domain(&mut self, input: &str) -> Result<bool, String> {
        let d = domain::normalize(input)?;
        if self.blocked_domains.iter().any(|x| x == &d) {
            return Ok(false);
        }
        self.blocked_domains.push(d);
        self.blocked_domains.sort();
        Ok(true)
    }

    pub fn remove_domain(&mut self, input: &str) -> Result<bool, String> {
        let d = domain::normalize(input)?;
        let before = self.blocked_domains.len();
        self.blocked_domains.retain(|x| x != &d);
        Ok(self.blocked_domains.len() != before)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UpstreamMode {
    /// Shroudly'yi otomatik bul, bulunamazsa doğrudan bağlan.
    Auto,
    /// Her zaman doğrudan bağlan.
    Direct,
    /// Sabit SOCKS5 adresi kullan.
    Socks5,
}

impl Default for UpstreamMode {
    fn default() -> Self {
        Self::Auto
    }
}

impl UpstreamMode {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Direct => "direct",
            Self::Socks5 => "socks5",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "auto" => Some(Self::Auto),
            "direct" => Some(Self::Direct),
            "socks5" => Some(Self::Socks5),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Upstream {
    pub mode: UpstreamMode,
    /// `127.0.0.1:10808` biçiminde sabit SOCKS5 adresi (mode = socks5).
    pub addr: Option<String>,
    /// Shroudly'yi 10808-10828 aralığında otomatik ara.
    pub scan_shroudly: bool,
}

impl Default for Upstream {
    fn default() -> Self {
        Self {
            mode: UpstreamMode::Auto,
            addr: None,
            scan_shroudly: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Lock {
    /// Unix saniye. Bu tarihten önce kilit açılamaz.
    pub locked_until: Option<i64>,
    /// Kilit açma talebinden sonra beklenecek süre.
    pub cooldown_minutes: u32,
    pub password_hash: Option<String>,
    pub recovery_hash: Option<String>,
    pub recovery_used: bool,
    /// Şifre doğrulandıktan sonra hesaplanan kesin açılma anı.
    pub pending_unlock_at: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub requested_at: Option<i64>,
}

impl Default for Lock {
    fn default() -> Self {
        Self {
            locked_until: None,
            cooldown_minutes: 25,
            password_hash: None,
            recovery_hash: None,
            recovery_used: false,
            pending_unlock_at: None,
            requested_at: None,
        }
    }
}

impl Lock {
    pub fn is_locked(&self) -> bool {
        self.password_hash.is_some() || self.locked_until.is_some()
    }

    /// Zayıflatıcı işlem (site silme / kilidi kaldırma) şu an yapılabilir mi?
    pub fn can_weaken(&self, now: i64) -> Result<(), String> {
        if !self.is_locked() {
            return Ok(());
        }
        match self.pending_unlock_at {
            None => Err("Request an unlock before changing this setting.".to_string()),
            Some(at) if now < at => Err(format!(
                "Waiting period: {} remaining.",
                format_duration(at - now)
            )),
            Some(_) => Ok(()),
        }
    }

    pub fn pending_remaining(&self, now: i64) -> Option<i64> {
        self.pending_unlock_at.map(|at| (at - now).max(0))
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct PolicyBackup {
    pub applied: bool,
    /// İlk uygulamadan önceki değerler; kaldırırken geri yazılır.
    pub entries: Vec<PolicyEntry>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub created_keys: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PolicyEntry {
    pub path: String,
    pub name: String,
    /// "sz" | "dword" | "absent"
    pub kind: String,
    pub value: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Stats {
    pub blocked_total: u64,
    pub last_block_domain: Option<String>,
    pub last_block_at: i64,
    pub block_seq: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub notification_domain: Option<String>,
}

pub struct ConfigStore {
    path: PathBuf,
    _writer: fs::File,
    committed: Config,
    key: Vec<u8>,
    cfg: Config,
    pub load_warning: Option<String>,
}

impl ConfigStore {
    pub fn load() -> io::Result<Self> {
        paths::ensure_dirs()?;
        Self::load_in(&paths::data_dir())
    }

    pub fn load_in(dir: &std::path::Path) -> io::Result<Self> {
        fs::create_dir_all(dir)?;
        let writer = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(dir.join("writer.lock"))?;
        writer.try_lock().map_err(io::Error::other)?;
        let path = dir.join("config.json");
        let backup = dir.join("config.bak.json");
        let secret = dir.join("secret.key");
        let first_run = !path.try_exists()? && !backup.try_exists()?;
        if !first_run && !secret.try_exists()? {
            return Err(io::Error::other(
                "Missing signing key for existing configuration",
            ));
        }
        let key = crypto::load_key_at(&secret)?;
        let (mut cfg, mut load_warning) = if first_run {
            (Config::default(), None)
        } else if let Some((cfg, _)) = read_verified(&path, &key)? {
            (cfg, None)
        } else if let Some((cfg, _)) = read_verified(&backup, &key)? {
            (
                cfg,
                Some("Recovered configuration from the verified backup".into()),
            )
        } else {
            return Err(io::Error::other(
                "No supported, signed configuration could be verified",
            ));
        };
        let stats_path = path.with_extension("stats.json");
        if stats_path.try_exists()? {
            let signed = fs::read(stats_path).and_then(|b| {
                serde_json::from_slice::<(Stats, String)>(&b).map_err(io::Error::other)
            });
            match signed {
                Ok((stats, signature))
                    if crypto::verify(
                        &key,
                        &serde_json::to_vec(&stats).map_err(io::Error::other)?,
                        &signature,
                    ) =>
                {
                    if stats.blocked_total >= cfg.stats.blocked_total {
                        cfg.stats = stats;
                    }
                }
                _ => load_warning = Some("Could not verify the latest block statistics".into()),
            }
        }
        Ok(Self {
            path,
            _writer: writer,
            key,
            committed: cfg.clone(),
            cfg,
            load_warning,
        })
    }

    pub fn config(&self) -> &Config {
        &self.cfg
    }

    pub fn config_mut(&mut self) -> &mut Config {
        &mut self.cfg
    }

    pub fn replace(&mut self, cfg: Config) {
        self.cfg = cfg;
    }

    pub fn save(&mut self) -> io::Result<()> {
        match self.persist() {
            Ok(()) => {
                self.committed.clone_from(&self.cfg);
                Ok(())
            }
            Err(error) => {
                self.cfg.clone_from(&self.committed);
                Err(error)
            }
        }
    }

    pub fn save_stats(&mut self) -> io::Result<()> {
        let stats = &self.cfg.stats;
        let body = serde_json::to_vec(stats).map_err(io::Error::other)?;
        let signed = serde_json::to_vec(&(stats, crypto::sign(&self.key, &body)))
            .map_err(io::Error::other)?;
        let path = self.path.with_extension("stats.json");
        let tmp = path.with_extension("stats.tmp");
        write_synced(&tmp, &signed)?;
        fs::rename(tmp, path)?;
        self.committed.stats.clone_from(stats);
        Ok(())
    }

    fn persist(&mut self) -> io::Result<()> {
        self.cfg.signature.clear();
        let body = serde_json::to_vec(&self.cfg).map_err(io::Error::other)?;
        self.cfg.signature = crypto::sign(&self.key, &body);

        let full = serde_json::to_vec_pretty(&self.cfg).map_err(io::Error::other)?;
        let tmp = self.path.with_extension("json.tmp");
        write_synced(&tmp, &full)?;

        if let Some((_, previous)) = read_verified(&self.path, &self.key)? {
            let backup = self.path.with_extension("bak.json");
            let pending = backup.with_extension("tmp");
            write_synced(&pending, &previous)?;
            fs::rename(pending, backup)?;
        }
        fs::rename(&tmp, &self.path)?;
        Ok(())
    }

    /// Zamanı gelen otomatik kilidi açar. Değişiklik olduysa `true` döner.
    pub fn tick_lock(&mut self, now: i64) -> bool {
        let Some(at) = self.cfg.lock.pending_unlock_at else {
            return false;
        };
        if now < at {
            return false;
        }
        self.cfg.lock = Lock {
            cooldown_minutes: self.cfg.lock.cooldown_minutes,
            ..Lock::default()
        };
        true
    }
}

fn write_synced(path: &std::path::Path, bytes: &[u8]) -> io::Result<()> {
    use std::io::Write;
    let mut file = fs::File::create(path)?;
    file.write_all(bytes)?;
    file.sync_all()
}

fn read_verified(path: &std::path::Path, key: &[u8]) -> io::Result<Option<(Config, Vec<u8>)>> {
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    let Ok(mut cfg) = serde_json::from_slice::<Config>(&bytes) else {
        return Ok(None);
    };
    if cfg.version != CONFIG_VERSION {
        return Err(io::Error::other("Unsupported config version"));
    }
    let signature = std::mem::take(&mut cfg.signature);
    let body = serde_json::to_vec(&cfg).map_err(io::Error::other)?;
    if !crypto::verify(key, &body, &signature) {
        return Ok(None);
    }
    cfg.signature = signature;
    Ok(Some((cfg, bytes)))
}

pub fn now_or_zero() -> i64 {
    unix_now()
}

#[cfg(test)]
mod persistence_tests {
    use super::*;
    #[test]
    fn failed_commit_rolls_back_and_preserves_verified_backup() {
        let dir = std::env::temp_dir().join(format!("cb-store-{}", rand::random::<u64>()));
        fs::create_dir(&dir).unwrap();
        let path = dir.join("config.json");
        let cfg = Config::default();
        let writer = fs::File::create(dir.join("writer.lock")).unwrap();
        let mut store = ConfigStore {
            path: path.clone(),
            key: vec![2; 32],
            committed: cfg.clone(),
            cfg,
            _writer: writer,
            load_warning: None,
        };
        store.save().unwrap();
        store.cfg.add_domain("example.com").unwrap();
        store.save().unwrap();
        let backup = dir.join("config.bak.json");
        let original = fs::read(&backup).unwrap();
        fs::write(&path, b"damaged").unwrap();
        store.save().unwrap();
        assert_eq!(fs::read(&backup).unwrap(), original);
        fs::create_dir(path.with_extension("json.tmp")).unwrap();
        store.cfg.blocked_domains.clear();
        assert!(store.save().is_err());
        assert!(store.cfg.domain_set().is_blocked("example.com"));
        drop(store);
        fs::remove_dir_all(dir).unwrap();
    }
}

#[cfg(test)]
mod signed_schema_tests {
    use super::*;
    #[test]
    fn version_one_without_optional_fields_verifies() {
        let key = [8; 32];
        let mut old = Config::default();
        old.add_domain("example.net").unwrap();
        let canonical = serde_json::to_vec(&old).unwrap();
        let text = String::from_utf8(canonical.clone()).unwrap();
        for key in ["requested_at", "block_text_snapshot", "notification_domain"] {
            assert!(!text.contains(key));
        }
        old.signature = crypto::sign(&key, &canonical);
        let path = std::env::temp_dir().join(format!("coreblock-signed-{}", rand::random::<u64>()));
        fs::write(&path, serde_json::to_vec(&old).unwrap()).unwrap();
        assert!(read_verified(&path, &key)
            .unwrap()
            .unwrap()
            .0
            .domain_set()
            .is_blocked("example.net"));
        old.version += 1;
        fs::write(&path, serde_json::to_vec(&old).unwrap()).unwrap();
        assert!(read_verified(&path, &key).is_err());
        fs::remove_file(path).unwrap();
    }
}

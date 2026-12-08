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
    pub open_text_on_block: bool,
    pub notify_cooldown_secs: u64,
    pub upstream: Upstream,
    pub lock: Lock,
    pub policies: PolicyBackup,
    pub stats: Stats,
    /// HMAC-SHA256 over the canonical JSON with this field emptied.
    pub signature: String,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            version: CONFIG_VERSION,
            proxy_port: DEFAULT_PROXY_PORT,
            blocked_domains: Vec::new(),
            block_text_path: None,
            open_text_on_block: true,
            notify_cooldown_secs: 45,
            upstream: Upstream::default(),
            lock: Lock::default(),
            policies: PolicyBackup::default(),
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

#[derive(Debug, Clone, Serialize, Deserialize)]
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
            None => Err(
                "Bu işlem kilitli. Önce şifreyle kilit açma isteği başlatmalısın.".to_string(),
            ),
            Some(at) if now < at => Err(format!(
                "Bekleme süresi henüz dolmadı: {} kaldı.",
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
}

pub struct ConfigStore {
    path: PathBuf,
    key: Vec<u8>,
    cfg: Config,
    pub load_warning: Option<String>,
}

impl ConfigStore {
    pub fn load() -> Self {
        let key = crypto::load_or_create_secret().unwrap_or_default();
        let mut load_warning = None;

        let cfg = match read_verified(&paths::config_path(), &key) {
            Some(cfg) => cfg,
            None => match read_verified(&paths::config_backup_path(), &key) {
                Some(cfg) => {
                    load_warning =
                        Some("Ana yapılandırma okunamadı; yedek kopya yüklendi.".to_string());
                    cfg
                }
                None => {
                    if paths::config_path().exists() {
                        load_warning = Some(
                            "Yapılandırma bozuk veya değiştirilmiş; varsayılanlar yüklendi."
                                .to_string(),
                        );
                    }
                    Config::default()
                }
            },
        };

        Self {
            path: paths::config_path(),
            key,
            cfg,
            load_warning,
        }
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
        paths::ensure_dirs()?;

        self.cfg.signature.clear();
        let body = serde_json::to_vec(&self.cfg).map_err(io::Error::other)?;
        self.cfg.signature = crypto::sign(&self.key, &body);

        let full = serde_json::to_vec_pretty(&self.cfg).map_err(io::Error::other)?;
        let tmp = self.path.with_extension("json.tmp");
        fs::write(&tmp, &full)?;

        if self.path.exists() {
            let _ = fs::copy(&self.path, paths::config_backup_path());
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

fn read_verified(path: &std::path::Path, key: &[u8]) -> Option<Config> {
    let bytes = fs::read(path).ok()?;
    let mut cfg: Config = serde_json::from_slice(&bytes).ok()?;
    let signature = cfg.signature.clone();
    if signature.is_empty() {
        return None;
    }
    cfg.signature.clear();
    let body = serde_json::to_vec(&cfg).ok()?;
    if !crypto::verify(key, &body, &signature) {
        return None;
    }
    cfg.signature = signature;
    Some(cfg)
}

pub fn now_or_zero() -> i64 {
    unix_now()
}

use std::collections::HashMap;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex, RwLock};
use std::time::Instant;

use coreblock_core::config::{Config, ConfigStore, Lock, UpstreamMode};
use coreblock_core::crypto;
use coreblock_core::domain::{self, DomainSet};
use coreblock_core::ipc::{LockResult, StatusData, UnlockResult};
use coreblock_core::util::{format_duration, unix_now};
use coreblock_core::{paths, VERSION};

use crate::logger::Logger;
use crate::upstream::{self, UpstreamTarget};

pub struct App {
    pub store: RwLock<ConfigStore>,
    pub domains: RwLock<DomainSet>,
    pub log: Logger,
    pub started_at: i64,
    pub shutdown: AtomicBool,
    upstream_cache: Mutex<Option<(UpstreamTarget, Instant)>>,
    warning: Mutex<Option<String>>,
    block_debounce: Mutex<HashMap<String, i64>>,
}

impl App {
    pub fn new() -> Arc<Self> {
        let mut store = ConfigStore::load();
        if store.config().block_text_path.is_none() {
            let path = paths::default_text_path();
            if !path.exists() {
                if let Some(parent) = path.parent() {
                    let _ = std::fs::create_dir_all(parent);
                }
                let _ = std::fs::write(&path, coreblock_core::blockpage::DEFAULT_TEXT);
            }
            store.config_mut().block_text_path = Some(path.display().to_string());
            let _ = store.save();
        }
        let mut warning = store.load_warning.clone();
        let cfg = store.config();
        let domains = cfg.domain_set();
        if domains.len() != cfg.blocked_domains.len() {
            warning = Some(
                "Listede geçersiz alan adı bulundu; geçersiz girdiler yok sayıldı.".to_string(),
            );
        }
        let app = Arc::new(Self {
            store: RwLock::new(store),
            domains: RwLock::new(domains),
            log: Logger::new(),
            started_at: unix_now(),
            shutdown: AtomicBool::new(false),
            upstream_cache: Mutex::new(None),
            warning: Mutex::new(warning),
            block_debounce: Mutex::new(HashMap::new()),
        });
        app.log.info(&format!(
            "CoreBlock {} başladı, veri dizini: {}",
            VERSION,
            paths::data_dir().display()
        ));
        app
    }

    pub fn config(&self) -> Config {
        self.store.read().unwrap().config().clone()
    }

    pub fn proxy_port(&self) -> u16 {
        self.store.read().unwrap().config().proxy_port
    }

    pub fn is_blocked(&self, host: &str) -> bool {
        self.domains.read().unwrap().is_blocked(host)
    }

    pub fn status(&self) -> StatusData {
        let now = unix_now();
        let cfg = self.config();
        let upstream_active = self.upstream_target().map(|t| t.label());
        let text_exists = cfg
            .block_text_path
            .as_deref()
            .map(|p| std::path::Path::new(p).is_file())
            .unwrap_or(false);
        let warning = self
            .warning
            .lock()
            .unwrap()
            .clone()
            .or_else(|| self.store.read().unwrap().load_warning.clone());

        StatusData {
            service_ok: true,
            version: VERSION.to_string(),
            proxy_port: cfg.proxy_port,
            domains: cfg.blocked_domains.clone(),
            text_path: cfg.block_text_path.clone(),
            text_exists,
            open_on_block: cfg.open_text_on_block,
            locked: cfg.lock.is_locked(),
            locked_until: cfg.lock.locked_until,
            cooldown_minutes: cfg.lock.cooldown_minutes,
            pending_unlock_at: cfg.lock.pending_unlock_at,
            pending_remaining: cfg.lock.pending_remaining(now),
            recovery_available: cfg.lock.recovery_hash.is_some() && !cfg.lock.recovery_used,
            upstream_mode: cfg.upstream.mode.as_str().to_string(),
            upstream_active,
            policy_applied: cfg.policies.applied,
            last_block_domain: cfg.stats.last_block_domain.clone(),
            last_block_at: cfg.stats.last_block_at,
            block_seq: cfg.stats.block_seq,
            blocked_total: cfg.stats.blocked_total,
            started_at: self.started_at,
            now,
            warning,
        }
    }

    pub fn add_domain(&self, input: &str) -> Result<String, String> {
        let normalized = domain::normalize(input)?;
        let mut store = self.store.write().unwrap();
        let added = store.config_mut().add_domain(&normalized)?;
        if added {
            store.save().map_err(|e| format!("Kaydedilemedi: {e}"))?;
            *self.domains.write().unwrap() = store.config().domain_set();
            self.log.info(&format!("Listeye eklendi: {normalized}"));
        }
        Ok(normalized)
    }

    /// Site silme. Kilitliyse şifre verilerek bekleme süreci başlatılır.
    pub fn remove_domain(&self, input: &str, password: Option<&str>) -> Result<String, String> {
        let normalized = domain::normalize(input)?;
        let mut store = self.store.write().unwrap();
        let now = unix_now();

        if store.config().lock.is_locked() {
            match store.config().lock.can_weaken(now) {
                Ok(()) => {}
                Err(message) => {
                    if let Some(password) = password {
                        if verify_password(store.config(), password) {
                            let at = compute_unlock_at(&store.config().lock, now);
                            store.config_mut().lock.pending_unlock_at = Some(at);
                            store.save().map_err(|e| format!("Kaydedilemedi: {e}"))?;
                            return Err(format!(
                                "Kilit açma süreci başladı. {} sonra tekrar dene.",
                                format_duration(at - now)
                            ));
                        }
                        return Err("Şifre yanlış.".to_string());
                    }
                    return Err(message);
                }
            }
        }

        if !store.config_mut().remove_domain(&normalized)? {
            return Err("Bu alan adı listede yok.".to_string());
        }
        store.save().map_err(|e| format!("Kaydedilemedi: {e}"))?;
        *self.domains.write().unwrap() = store.config().domain_set();
        self.log.info(&format!("Listeden çıkarıldı: {normalized}"));
        Ok(normalized)
    }

    pub fn set_text(&self, path: Option<String>, open_on_block: bool) -> Result<(), String> {
        let mut store = self.store.write().unwrap();
        let path = path
            .map(|p| p.trim().to_string())
            .filter(|p| !p.is_empty());
        if let Some(p) = &path {
            if !std::path::Path::new(p).is_file() {
                return Err("Metin dosyası bulunamadı.".to_string());
            }
        }
        store.config_mut().block_text_path = path;
        store.config_mut().open_text_on_block = open_on_block;
        store.save().map_err(|e| format!("Kaydedilemedi: {e}"))
    }

    pub fn lock(
        &self,
        until: Option<i64>,
        password: &str,
        cooldown_minutes: u32,
        recovery_code: Option<String>,
    ) -> Result<LockResult, String> {
        if password.chars().count() < 12 {
            return Err("Şifre en az 12 karakter olmalı.".to_string());
        }
        if cooldown_minutes > 1440 {
            return Err("Bekleme süresi en fazla 1440 dakika olabilir.".to_string());
        }
        let now = unix_now();
        if let Some(until) = until {
            if until <= now + 60 {
                return Err("Kilit tarihi en az bir dakika ileride olmalı.".to_string());
            }
        }
        let code = match recovery_code {
            Some(code) if code.trim().chars().count() >= 8 => code.trim().to_uppercase(),
            Some(_) => return Err("Kurtarma kodu en az 8 karakter olmalı.".to_string()),
            None => crypto::generate_recovery_code(),
        };

        let mut store = self.store.write().unwrap();
        if store.config().lock.is_locked() {
            return Err("Zaten kilitli. Önce mevcut kilidi aç.".to_string());
        }
        let new_lock = Lock {
            locked_until: until,
            cooldown_minutes,
            password_hash: Some(crypto::hash_secret(password)?),
            recovery_hash: Some(crypto::hash_secret(&code)?),
            recovery_used: false,
            pending_unlock_at: None,
        };
        store.config_mut().lock = new_lock;
        store.save().map_err(|e| format!("Kaydedilemedi: {e}"))?;
        self.log.info("Kilit etkinleştirildi.");
        Ok(LockResult {
            recovery_code: code,
            unlock_at: until,
        })
    }

    pub fn unlock_request(&self, password: &str) -> Result<UnlockResult, String> {
        let now = unix_now();
        let mut store = self.store.write().unwrap();
        if !store.config().lock.is_locked() {
            return Err("Kilit zaten açık.".to_string());
        }
        if let Some(at) = store.config().lock.pending_unlock_at {
            return Ok(UnlockResult {
                unlock_at: at,
                remaining_secs: (at - now).max(0),
            });
        }

        let lock = store.config().lock.clone();
        let password_ok = lock
            .password_hash
            .as_deref()
            .map(|hash| crypto::verify_secret(hash, password))
            .unwrap_or(false);
        let recovery_ok = !lock.recovery_used
            && lock
                .recovery_hash
                .as_deref()
                .map(|hash| crypto::verify_secret(hash, password))
                .unwrap_or(false);

        if !password_ok && !recovery_ok {
            return Err("Şifre veya kurtarma kodu yanlış.".to_string());
        }
        if recovery_ok && !password_ok {
            store.config_mut().lock.recovery_used = true;
            self.log
                .warn("Kurtarma kodu kullanıldı; kod artık geçersiz.");
        }

        let at = compute_unlock_at(&lock, now);
        store.config_mut().lock.pending_unlock_at = Some(at);
        store.save().map_err(|e| format!("Kaydedilemedi: {e}"))?;
        self.log.info(&format!(
            "Kilit açma süreci başladı, açılma zamanı: {at}"
        ));
        Ok(UnlockResult {
            unlock_at: at,
            remaining_secs: (at - now).max(0),
        })
    }

    pub fn unlock_cancel(&self) -> Result<(), String> {
        let mut store = self.store.write().unwrap();
        if store.config_mut().lock.pending_unlock_at.take().is_some() {
            store.save().map_err(|e| format!("Kaydedilemedi: {e}"))?;
            self.log.info("Kilit açma talebi iptal edildi.");
        }
        Ok(())
    }

    pub fn set_upstream(&self, mode: &str, addr: Option<String>) -> Result<(), String> {
        let mode = UpstreamMode::parse(mode).ok_or("Geçersiz üst kaynak modu.".to_string())?;
        let addr = addr.map(|a| a.trim().to_string()).filter(|a| !a.is_empty());
        if mode == UpstreamMode::Socks5 {
            let Some(addr) = addr.clone() else {
                return Err("SOCKS5 modu için adres gerekli.".to_string());
            };
            addr.parse::<std::net::SocketAddr>()
                .map_err(|_| "Adres 127.0.0.1:10808 biçiminde olmalı.".to_string())?;
        }
        let mut store = self.store.write().unwrap();
        store.config_mut().upstream.mode = mode;
        store.config_mut().upstream.addr = addr;
        store.save().map_err(|e| format!("Kaydedilemedi: {e}"))?;
        self.invalidate_upstream();
        Ok(())
    }

    /// Her saniye çağrılır: süresi gelen kilidi açar.
    pub fn tick(&self) {
        let changed = {
            let mut store = self.store.write().unwrap();
            let changed = store.tick_lock(unix_now());
            if changed {
                let _ = store.save();
            }
            changed
        };
        if changed {
            self.log.info("Bekleme süresi doldu, kilit açıldı.");
        }
    }

    /// Engellenen isteği kaydeder. Yeni bir bildirim tetiklenmeli mi?
    pub fn note_block(&self, host: &str) -> bool {
        let now = unix_now();
        let cooldown = self.config().notify_cooldown_secs as i64;
        let notify = {
            let mut debounce = self.block_debounce.lock().unwrap();
            let last = debounce.get(host).copied().unwrap_or(0);
            if now - last >= cooldown {
                debounce.insert(host.to_string(), now);
                true
            } else {
                false
            }
        };

        let mut store = self.store.write().unwrap();
        let stats = &mut store.config_mut().stats;
        stats.blocked_total = stats.blocked_total.saturating_add(1);
        stats.last_block_domain = Some(host.to_string());
        stats.last_block_at = now;
        if notify {
            stats.block_seq = stats.block_seq.saturating_add(1);
            let _ = store.save();
        }
        notify
    }

    pub fn upstream_target(&self) -> Option<UpstreamTarget> {
        let cfg = self.config();
        match cfg.upstream.mode {
            UpstreamMode::Direct => return Some(UpstreamTarget::Direct),
            UpstreamMode::Socks5 => {
                if let Some(addr) = cfg.upstream.addr.as_deref() {
                    if let Ok(addr) = addr.parse() {
                        return Some(UpstreamTarget::Socks5(addr));
                    }
                }
                return Some(UpstreamTarget::Direct);
            }
            UpstreamMode::Auto => {}
        }

        if let Ok(cache) = self.upstream_cache.lock() {
            if let Some((target, at)) = cache.as_ref() {
                if at.elapsed().as_secs() < 10 {
                    return Some(target.clone());
                }
            }
        }

        let found = if cfg.upstream.scan_shroudly {
            upstream::scan_shroudly()
        } else {
            None
        };
        let target = match found {
            Some(addr) => UpstreamTarget::Socks5(addr),
            None => UpstreamTarget::Direct,
        };
        if let Ok(mut cache) = self.upstream_cache.lock() {
            *cache = Some((target.clone(), Instant::now()));
        }
        Some(target)
    }

    pub fn invalidate_upstream(&self) {
        if let Ok(mut cache) = self.upstream_cache.lock() {
            *cache = None;
        }
    }
}

fn verify_password(cfg: &Config, password: &str) -> bool {
    cfg.lock
        .password_hash
        .as_deref()
        .map(|hash| crypto::verify_secret(hash, password))
        .unwrap_or(false)
}

fn compute_unlock_at(lock: &Lock, now: i64) -> i64 {
    let cooldown = now + (lock.cooldown_minutes as i64) * 60;
    cooldown.max(lock.locked_until.unwrap_or(0))
}

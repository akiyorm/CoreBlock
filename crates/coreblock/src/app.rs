use std::collections::HashMap;
use std::net::{Shutdown, TcpStream};
use std::sync::atomic::AtomicBool;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Instant;

use coreblock_core::config::{ConfigStore, Lock, UpstreamMode};
use coreblock_core::crypto;
use coreblock_core::domain::{self, DomainSet};
use coreblock_core::ipc::{LockResult, StatusData, UnlockResult};
use coreblock_core::util::unix_now;
use coreblock_core::{paths, VERSION};

use crate::logger::Logger;
use crate::upstream::{self, UpstreamTarget};

pub enum Removal {
    Removed(String),
    Pending(i64),
}

struct Flow {
    host: String,
    sni: Option<String>,
    client: TcpStream,
    server: TcpStream,
}
impl Flow {
    fn close(&self) {
        let _ = self.client.shutdown(Shutdown::Both);
        let _ = self.server.shutdown(Shutdown::Both);
    }
}

pub struct Connection<'a> {
    app: &'a App,
    id: u64,
}
impl Connection<'_> {
    pub fn allow_sni(&self, host: &str) -> bool {
        let rules = self.app.domains.read().unwrap();
        if rules.is_blocked(host) {
            return false;
        }
        if let Some(flow) = self.app.flows.lock().unwrap().get_mut(&self.id) {
            flow.sni = Some(host.into());
        }
        true
    }
}
impl Drop for Connection<'_> {
    fn drop(&mut self) {
        self.app.flows.lock().unwrap().remove(&self.id);
    }
}

pub struct App {
    flows: Mutex<HashMap<u64, Flow>>,
    flow_id: AtomicU64,
    pub store: RwLock<ConfigStore>,
    pub domains: RwLock<DomainSet>,
    pub log: Logger,
    pub started_at: i64,
    clock_origin: Instant,
    pub shutdown: AtomicBool,
    pub proxy_ready: AtomicBool,
    pub policy_active: AtomicBool,
    last_route: Mutex<Option<UpstreamTarget>>,
    upstream_cache: Mutex<Option<(UpstreamTarget, Instant)>>,
    warning: Mutex<Option<String>>,
    block_debounce: Mutex<HashMap<String, Instant>>,
    auth_attempt: Mutex<Option<Instant>>,
}

impl App {
    pub fn new() -> std::io::Result<Arc<Self>> {
        let mut store = ConfigStore::load()?;
        if store.config().signature.is_empty() {
            let path = paths::default_text_path();
            store.config_mut().block_text_snapshot =
                Some(coreblock_core::blockpage::DEFAULT_TEXT.to_owned());
            store.config_mut().block_text_path = Some(path.display().to_string());
            store.save()?;
        }
        let mut warning = store.load_warning.clone();
        let cfg = store.config();
        let domains = cfg.domain_set();
        if domains.len() != cfg.blocked_domains.len() {
            warning = Some("Invalid domain entries were ignored.".to_string());
        }
        let app = Arc::new(Self {
            flows: Mutex::new(HashMap::new()),
            flow_id: AtomicU64::new(0),
            store: RwLock::new(store),
            domains: RwLock::new(domains),
            log: Logger::new(),
            started_at: unix_now(),
            clock_origin: Instant::now(),
            shutdown: AtomicBool::new(false),
            proxy_ready: AtomicBool::new(false),
            policy_active: AtomicBool::new(false),
            last_route: Mutex::new(None),
            upstream_cache: Mutex::new(None),
            warning: Mutex::new(warning),
            auth_attempt: Mutex::new(None),
            block_debounce: Mutex::new(HashMap::new()),
        });
        app.log.info(&format!(
            "CoreBlock {} started in {}",
            VERSION,
            paths::data_dir().display()
        ));
        Ok(app)
    }

    pub fn track(
        &self,
        host: &str,
        client: &TcpStream,
        server: &TcpStream,
    ) -> std::io::Result<Connection<'_>> {
        let rules = self.domains.read().unwrap();
        let mut flows = self.flows.lock().unwrap();
        if self.shutdown.load(Ordering::Acquire) || rules.is_blocked(host) {
            return Err(std::io::ErrorKind::PermissionDenied.into());
        }
        let id = self.flow_id.fetch_add(1, Ordering::Relaxed);
        flows.insert(
            id,
            Flow {
                host: host.into(),
                sni: None,
                client: client.try_clone()?,
                server: server.try_clone()?,
            },
        );
        Ok(Connection { app: self, id })
    }

    pub fn close_connections(&self) {
        for flow in self.flows.lock().unwrap().values() {
            flow.close();
        }
    }

    pub fn block_page(&self, host: &str) -> String {
        let store = self.store.read().unwrap();
        let cfg = store.config();
        coreblock_core::blockpage::render(
            host,
            cfg.block_text_snapshot
                .as_deref()
                .unwrap_or(coreblock_core::blockpage::DEFAULT_TEXT),
            cfg.lock.locked_until,
            unix_now(),
        )
    }

    pub fn lock_now(&self) -> i64 {
        unix_now().min(
            self.started_at
                .saturating_add(self.clock_origin.elapsed().as_secs() as i64),
        )
    }

    pub fn proxy_port(&self) -> u16 {
        self.store.read().unwrap().config().proxy_port
    }

    pub fn is_blocked(&self, host: &str) -> bool {
        self.domains.read().unwrap().is_blocked(host)
    }

    pub fn status(&self) -> StatusData {
        let now = self.lock_now();
        let upstream_active = self.last_route.lock().unwrap().as_ref().map(|t| t.label());
        let store = self.store.read().unwrap();
        let cfg = store.config();
        let text_exists = cfg.block_text_snapshot.is_some();
        let warning = self
            .warning
            .lock()
            .unwrap()
            .clone()
            .or_else(|| store.load_warning.clone());

        StatusData {
            service_ok: self.proxy_ready.load(std::sync::atomic::Ordering::Acquire)
                && !self.shutdown.load(std::sync::atomic::Ordering::Acquire),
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
            requested_at: cfg.lock.requested_at,
            pending_remaining: cfg.lock.pending_remaining(now),
            recovery_available: cfg.lock.recovery_hash.is_some() && !cfg.lock.recovery_used,
            upstream_mode: cfg.upstream.mode.as_str().to_string(),
            upstream_active,
            policy_applied: self
                .policy_active
                .load(std::sync::atomic::Ordering::Acquire),
            last_block_domain: cfg.stats.last_block_domain.clone(),
            last_block_at: cfg.stats.last_block_at,
            block_seq: cfg.stats.block_seq,
            notification_domain: cfg.stats.notification_domain.clone(),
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
            store.save().map_err(|e| format!("Cannot save: {e}"))?;
            let mut rules = self.domains.write().unwrap();
            *rules = store.config().domain_set();
            for flow in self.flows.lock().unwrap().values() {
                if rules.is_blocked(&flow.host)
                    || flow.sni.as_deref().is_some_and(|s| rules.is_blocked(s))
                {
                    flow.close();
                }
            }
            self.log.info(&format!("Domain added: {normalized}"));
        }
        Ok(normalized)
    }

    /// Site silme. Kilitliyse şifre verilerek bekleme süreci başlatılır.
    pub fn remove_domain(&self, input: &str, password: Option<&str>) -> Result<Removal, String> {
        let normalized = domain::normalize(input)?;
        let mut store = self.store.write().unwrap();
        if !store.config().blocked_domains.contains(&normalized) {
            return Err("Domain is not on the list".into());
        }
        if let Err(reason) = store.config().lock.can_weaken(self.lock_now()) {
            drop(store);
            let password = password.ok_or(reason)?;
            let scheduled = self.unlock_request(password)?;
            return Ok(Removal::Pending(scheduled.unlock_at));
        }
        if !store.config_mut().remove_domain(&normalized)? {
            return Err("Domain is not on the list.".to_string());
        }
        store.save().map_err(|e| format!("Cannot save: {e}"))?;
        *self.domains.write().unwrap() = store.config().domain_set();
        self.log.info(&format!("Domain removed: {normalized}"));
        Ok(Removal::Removed(normalized))
    }

    pub fn set_text(
        &self,
        path: Option<String>,
        text: Option<String>,
        open_on_block: bool,
    ) -> Result<(), String> {
        let mut store = self.store.write().unwrap();
        let path = path.map(|p| p.trim().to_string()).filter(|p| !p.is_empty());
        store.config_mut().block_text_snapshot = text;
        store.config_mut().block_text_path = path;
        store.config_mut().open_text_on_block = open_on_block;
        store.save().map_err(|e| format!("Cannot save: {e}"))
    }

    pub fn lock(
        &self,
        until: Option<i64>,
        password: &str,
        cooldown_minutes: u32,
        recovery_code: Option<String>,
    ) -> Result<LockResult, String> {
        if password.chars().count() < 12 {
            return Err("Use at least 12 characters.".to_string());
        }
        if cooldown_minutes > 1440 {
            return Err("The maximum waiting period is 1440 minutes.".to_string());
        }
        let now = unix_now();
        if let Some(until) = until {
            if until > 4_134_067_199 {
                return Err("Lock date must be in 2100 or earlier".into());
            }
            if until <= now + 60 {
                return Err("Choose a date at least one minute in the future.".to_string());
            }
        }
        let code = match recovery_code {
            Some(code)
                if code.trim().split('-').count() == 4
                    && code
                        .trim()
                        .split('-')
                        .all(|s| s.len() == 5 && s.bytes().all(|b| b.is_ascii_alphanumeric())) =>
            {
                code.trim().to_ascii_uppercase()
            }
            Some(_) => {
                return Err("Use a recovery code in XXXXX-XXXXX-XXXXX-XXXXX format.".to_string())
            }
            None => crypto::generate_recovery_code(),
        };

        let _auth = self.auth_attempt.lock().unwrap();
        if self.store.read().unwrap().config().lock.is_locked() {
            return Err("Already locked. Unlock before setting a new lock.".to_string());
        }
        let new_lock = Lock {
            locked_until: until,
            cooldown_minutes,
            password_hash: Some(crypto::hash_secret(password)?),
            recovery_hash: Some(crypto::hash_secret(&code)?),
            recovery_used: false,
            pending_unlock_at: None,
            requested_at: None,
        };
        let mut store = self.store.write().unwrap();
        store.config_mut().lock = new_lock;
        store.save().map_err(|e| format!("Cannot save: {e}"))?;
        self.log.info("Lock enabled.");
        Ok(LockResult {
            recovery_code: code,
            unlock_at: until,
        })
    }

    pub fn unlock_request(&self, password: &str) -> Result<UnlockResult, String> {
        let mut attempt = self.auth_attempt.lock().unwrap();
        let now = self.lock_now();
        let store = self.store.read().unwrap();
        if !store.config().lock.is_locked() {
            return Err("Already unlocked.".to_string());
        }
        if let Some(at) = store.config().lock.pending_unlock_at {
            return Ok(UnlockResult {
                unlock_at: at,
                remaining_secs: (at - now).max(0),
            });
        }

        let lock = store.config().lock.clone();
        drop(store);
        if attempt.is_some_and(|t| t.elapsed().as_secs() < 1) {
            return Err("Wait before retrying".into());
        }
        let password_ok = lock
            .password_hash
            .as_deref()
            .map(|hash| crypto::verify_secret(hash, password))
            .unwrap_or(false);
        let recovery_ok = !password_ok
            && !lock.recovery_used
            && lock
                .recovery_hash
                .as_deref()
                .map(|hash| crypto::verify_secret(hash, &password.trim().to_uppercase()))
                .unwrap_or(false);

        if !password_ok && !recovery_ok {
            *attempt = Some(Instant::now());
            return Err("Incorrect password or recovery code.".to_string());
        }
        let mut store = self.store.write().unwrap();
        if store.config().lock != lock {
            return Err("Lock state changed. Retry.".into());
        }
        if recovery_ok && !password_ok {
            store.config_mut().lock.recovery_used = true;
            self.log.warn("Recovery code consumed.");
        }

        let now = self.lock_now();
        let at = compute_unlock_at(&lock, now);
        store.config_mut().lock.requested_at = Some(now);
        store.config_mut().lock.pending_unlock_at = Some(at);
        store.save().map_err(|e| format!("Cannot save: {e}"))?;
        self.log.info(&format!("Unlock scheduled for {at}"));
        Ok(UnlockResult {
            unlock_at: at,
            remaining_secs: (at - now).max(0),
        })
    }

    pub fn unlock_cancel(&self) -> Result<(), String> {
        let mut store = self.store.write().unwrap();
        if store.tick_lock(self.lock_now()) {
            return store.save().map_err(|e| e.to_string());
        }
        if store.config_mut().lock.pending_unlock_at.take().is_some() {
            store.config_mut().lock.requested_at = None;
            store.save().map_err(|e| format!("Cannot save: {e}"))?;
            self.log.info("Unlock request canceled.");
        }
        Ok(())
    }

    pub fn set_upstream(&self, mode: &str, addr: Option<String>) -> Result<(), String> {
        let mode = UpstreamMode::parse(mode).ok_or("Invalid upstream mode.".to_string())?;
        let addr = addr.map(|a| a.trim().to_string()).filter(|a| !a.is_empty());
        if mode == UpstreamMode::Socks5 {
            let Some(addr) = addr.clone() else {
                return Err("SOCKS5 mode requires an address.".to_string());
            };
            addr.parse::<std::net::SocketAddr>()
                .map_err(|_| "Use a socket address such as 127.0.0.1:10808.".to_string())?;
        }
        let mut store = self.store.write().unwrap();
        store.config().lock.can_weaken(self.lock_now())?;
        store.config_mut().upstream.mode = mode;
        store.config_mut().upstream.addr = addr;
        store.save().map_err(|e| format!("Cannot save: {e}"))?;
        self.invalidate_upstream();
        *self.last_route.lock().unwrap() = None;
        Ok(())
    }

    /// Her saniye çağrılır: süresi gelen kilidi açar.
    pub fn tick(&self) {
        let changed = {
            let mut store = self.store.write().unwrap();
            let changed = store.tick_lock(self.lock_now());
            if changed {
                if let Err(e) = store.save() {
                    self.log.error(&format!("Unlock save failed: {e}"));
                    return;
                }
            }
            changed
        };
        if changed {
            self.log.info("Waiting period complete. Unlocked.");
        }
    }

    /// Engellenen isteği kaydeder. Yeni bir bildirim tetiklenmeli mi?
    pub fn note_block(&self, host: &str) -> bool {
        let now = unix_now();
        let cooldown = std::time::Duration::from_secs(
            self.store.read().unwrap().config().notify_cooldown_secs,
        );
        let notify = {
            let mut debounce = self.block_debounce.lock().unwrap();
            let notify = !debounce.get(host).is_some_and(|at| at.elapsed() < cooldown);
            if notify {
                if debounce.len() >= 1024 {
                    debounce.retain(|_, at| at.elapsed() < cooldown);
                    if debounce.len() >= 1024 {
                        if let Some(oldest) = debounce
                            .iter()
                            .min_by_key(|(_, at)| **at)
                            .map(|(h, _)| h.clone())
                        {
                            debounce.remove(&oldest);
                        }
                    }
                }
                debounce.insert(host.into(), Instant::now());
            }
            notify
        };
        let mut store = self.store.write().unwrap();
        let stats = &mut store.config_mut().stats;
        stats.blocked_total = stats.blocked_total.saturating_add(1);
        stats.last_block_domain = Some(host.to_string());
        stats.last_block_at = now;
        if notify {
            stats.notification_domain = Some(host.into());
            stats.block_seq = stats.block_seq.saturating_add(1);
        }
        if let Err(e) = store.save_stats() {
            self.log
                .error(&format!("Cannot save block statistics: {e}"));
        }
        notify
    }

    pub fn connect(&self, host: &str, port: u16) -> std::io::Result<TcpStream> {
        let settings = self.store.read().unwrap().config().upstream.clone();
        let preferred = self.upstream_target(&settings)?;
        let (stream, actual) = match upstream::connect(&preferred, host, port) {
            Ok(stream) => (stream, preferred),
            Err(_)
                if settings.mode == UpstreamMode::Auto && preferred != UpstreamTarget::Direct =>
            {
                self.invalidate_upstream();
                (
                    upstream::direct_connect(host, port)?,
                    UpstreamTarget::Direct,
                )
            }
            Err(e) => return Err(e),
        };
        stream.set_read_timeout(Some(std::time::Duration::from_secs(60)))?;
        stream.set_write_timeout(Some(std::time::Duration::from_secs(30)))?;
        *self.last_route.lock().unwrap() = Some(actual);
        Ok(stream)
    }

    fn upstream_target(
        &self,
        upstream: &coreblock_core::config::Upstream,
    ) -> std::io::Result<UpstreamTarget> {
        match upstream.mode {
            UpstreamMode::Direct => return Ok(UpstreamTarget::Direct),
            UpstreamMode::Socks5 => {
                if let Some(addr) = upstream.addr.as_deref() {
                    if let Ok(addr) = addr.parse() {
                        return Ok(UpstreamTarget::Socks5(addr));
                    }
                }
                return Err(std::io::Error::other("Invalid configured SOCKS5 address"));
            }
            UpstreamMode::Auto => {}
        }

        let mut cache = self.upstream_cache.lock().unwrap();
        {
            if let Some((target, at)) = cache.as_ref() {
                if at.elapsed().as_secs() < 10 {
                    return Ok(target.clone());
                }
            }
        }

        let found = if upstream.scan_shroudly {
            upstream::scan_shroudly()
        } else {
            None
        };
        let target = match found {
            Some(addr) => UpstreamTarget::Socks5(addr),
            None => UpstreamTarget::Direct,
        };
        *cache = Some((target.clone(), Instant::now()));
        Ok(target)
    }

    pub fn invalidate_upstream(&self) {
        if let Ok(mut cache) = self.upstream_cache.lock() {
            *cache = None;
        }
    }
}

fn compute_unlock_at(lock: &Lock, now: i64) -> i64 {
    let cooldown = now + (lock.cooldown_minutes as i64) * 60;
    cooldown.max(lock.locked_until.unwrap_or(0))
}

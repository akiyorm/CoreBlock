use std::collections::HashSet;
use std::net::{Ipv4Addr, Ipv6Addr};

/// Public suffix listesinin küçük ama pratik bir alt kümesi. Amaç, kullanıcının
/// yanlışlıkla "com" veya "com.tr" gibi tüm interneti kilitleyen bir girdi
/// eklemesini engellemek.
const PUBLIC_SUFFIXES: &[&str] = &[
    "com.tr", "net.tr", "org.tr", "gov.tr", "edu.tr", "av.tr", "bel.tr", "biz.tr", "info.tr",
    "k12.tr", "name.tr", "pol.tr", "tel.tr", "tsk.tr", "tv.tr", "web.tr", "gen.tr", "co.uk",
    "org.uk", "ac.uk", "gov.uk", "ltd.uk", "plc.uk", "me.uk", "net.uk", "sch.uk", "com.au",
    "net.au", "org.au", "edu.au", "gov.au", "asn.au", "id.au", "co.nz", "net.nz", "org.nz",
    "govt.nz", "ac.nz", "co.jp", "ne.jp", "or.jp", "ac.jp", "go.jp", "com.br", "net.br",
    "org.br", "gov.br", "edu.br", "co.in", "net.in", "org.in", "firm.in", "gen.in", "ind.in",
    "com.cn", "net.cn", "org.cn", "gov.cn", "edu.cn", "com.mx", "com.ar", "com.co", "com.es",
    "co.za", "org.za", "com.ua", "co.il", "org.il", "com.sg", "com.hk", "com.tw", "com.my",
    "co.id", "co.th", "com.ph", "com.vn", "com.pk", "com.eg", "com.sa", "com.ae",
];

#[derive(Debug, Clone, Default)]
pub struct DomainSet {
    exact: HashSet<String>,
}

impl DomainSet {
    pub fn new<I: IntoIterator<Item = S>, S: AsRef<str>>(items: I) -> Self {
        let mut exact = HashSet::new();
        for item in items {
            if let Ok(d) = normalize(item.as_ref()) {
                exact.insert(d);
            }
        }
        Self { exact }
    }

    pub fn len(&self) -> usize {
        self.exact.len()
    }

    pub fn is_empty(&self) -> bool {
        self.exact.is_empty()
    }

    /// `host` kendisi veya bir alt alan adı olarak listede mi?
    pub fn is_blocked(&self, host: &str) -> bool {
        let h = normalize_host(host);
        if h.is_empty() || self.exact.is_empty() {
            return false;
        }
        if is_ip_literal(&h) {
            return self.exact.contains(&h);
        }
        let mut label = h.as_str();
        loop {
            if self.exact.contains(label) {
                return true;
            }
            match label.find('.') {
                Some(i) => label = &label[i + 1..],
                None => return false,
            }
        }
    }
}

/// Kullanıcı girdisini (URL, scheme, yol, port, büyük harf) alan adına indirger.
pub fn normalize(input: &str) -> Result<String, String> {
    let raw = input.trim();
    if raw.is_empty() {
        return Err("Alan adı boş olamaz.".to_string());
    }

    let mut s = raw.to_lowercase();

    // scheme
    if let Some(p) = s.find("://") {
        s = s[p + 3..].to_string();
    } else if let Some(rest) = s.strip_prefix("//") {
        s = rest.to_string();
    }

    // kullanıcı bilgisi
    if let Some(p) = s.rfind('@') {
        s = s[p + 1..].to_string();
    }

    // yol / sorgu / parça
    if let Some(p) = s.find(|c| c == '/' || c == '?' || c == '#') {
        s.truncate(p);
    }

    // port (IPv6 köşeli parantezli)
    if s.starts_with('[') {
        if let Some(end) = s.find(']') {
            let host = s[1..end].to_string();
            return finish_host(&host);
        }
        return Err("Geçersiz IPv6 adresi.".to_string());
    }
    if s.matches(':').count() == 1 {
        if let Some((host, port)) = s.rsplit_once(':') {
            if !port.is_empty() && port.chars().all(|c| c.is_ascii_digit()) {
                s = host.to_string();
            }
        }
    }

    finish_host(&s)
}

fn finish_host(s: &str) -> Result<String, String> {
    let mut host = s.trim().trim_end_matches('.').to_string();
    if host.is_empty() {
        return Err("Alan adı boş olamaz.".to_string());
    }

    if is_ip_literal(&host) {
        if host == "127.0.0.1" || host == "::1" {
            return Err("Yerel adresler engellenemez.".to_string());
        }
        return Ok(host);
    }

    // Unicode -> punycode
    if !host.is_ascii() {
        host = idna::domain_to_ascii(&host).map_err(|_| "Geçersiz alan adı.".to_string())?;
        host = host.trim_end_matches('.').to_string();
    }

    if host == "localhost" {
        return Err("Yerel adresler engellenemez.".to_string());
    }
    if host.len() > 253 {
        return Err("Alan adı çok uzun.".to_string());
    }
    let labels: Vec<&str> = host.split('.').collect();
    if labels.len() < 2 {
        return Err("En az iki parçalı bir alan adı gir (örn. abc1.com).".to_string());
    }
    for label in &labels {
        if label.is_empty() || label.len() > 63 {
            return Err("Geçersiz alan adı.".to_string());
        }
        if !label
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-')
        {
            return Err("Alan adında geçersiz karakter var.".to_string());
        }
        if label.starts_with('-') || label.ends_with('-') {
            return Err("Alan adı parçası tire ile başlayıp bitemez.".to_string());
        }
    }

    let suffix_len = labels.len();
    let joined = labels.join(".");
    if PUBLIC_SUFFIXES.contains(&joined.as_str()) || suffix_len < 2 {
        return Err("Genel uzantılar (com, com.tr gibi) engellenemez; tam alan adı gir."
            .to_string());
    }

    Ok(joined)
}

/// Host başlığı / SNI / CONNECT hedefi için toleranslı temizlik.
pub fn normalize_host(input: &str) -> String {
    let mut s = input.trim().to_lowercase();
    if s.starts_with('[') {
        if let Some(end) = s.find(']') {
            s = s[1..end].to_string();
        }
    } else if s.matches(':').count() == 1 {
        if let Some((host, port)) = s.rsplit_once(':') {
            if !port.is_empty() && port.chars().all(|c| c.is_ascii_digit()) {
                s = host.to_string();
            }
        }
    }
    s.trim_end_matches('.').to_string()
}

pub fn is_ip_literal(host: &str) -> bool {
    host.parse::<Ipv4Addr>().is_ok() || host.parse::<Ipv6Addr>().is_ok()
}

/// Kaba ama işe yarar alan adı doğrulaması (SNI / Host başlığı için).
pub fn is_valid_hostname(host: &str) -> bool {
    if host.is_empty() || host.len() > 253 {
        return false;
    }
    if is_ip_literal(host) {
        return true;
    }
    let labels: Vec<&str> = host.split('.').collect();
    if labels.len() < 2 {
        return false;
    }
    labels.iter().all(|l| {
        !l.is_empty()
            && l.len() <= 63
            && l.chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
            && !l.starts_with('-')
            && !l.ends_with('-')
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_inputs() {
        assert_eq!(normalize("https://ABC1.com/path?q=1").unwrap(), "abc1.com");
        assert_eq!(normalize("abc1.com:443").unwrap(), "abc1.com");
        assert_eq!(normalize("  sub.abc1.com. ").unwrap(), "sub.abc1.com");
        assert!(normalize("com").is_err());
        assert!(normalize("com.tr").is_err());
        assert!(normalize("localhost").is_err());
    }

    #[test]
    fn matches_subdomains_only() {
        let set = DomainSet::new(["abc1.com"]);
        assert!(set.is_blocked("abc1.com"));
        assert!(set.is_blocked("www.abc1.com"));
        assert!(set.is_blocked("a.b.abc1.com"));
        assert!(!set.is_blocked("abc1.com.evil.net"));
        assert!(!set.is_blocked("xabc1.com"));
        assert!(!set.is_blocked("abc2.com"));
    }
}

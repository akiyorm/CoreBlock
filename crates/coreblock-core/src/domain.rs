use std::collections::HashSet;
use std::net::{Ipv4Addr, Ipv6Addr};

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
        return Err("Domain is empty.".to_string());
    }

    let mut s = raw.to_lowercase();

    // scheme
    if let Some(p) = s.find("://") {
        s = s[p + 3..].to_string();
    } else if let Some(rest) = s.strip_prefix("//") {
        s = rest.to_string();
    }

    let authority = s.split(['/', '?', '#']).next().unwrap_or("");
    let authority = authority.rsplit('@').next().unwrap_or("");
    let (host, _) = authority_parts(authority, 80).ok_or("Invalid host or port")?;
    finish_host(&host)
}

pub fn authority_parts(value: &str, default_port: u16) -> Option<(String, u16)> {
    let (host, port) = if let Some(rest) = value.strip_prefix('[') {
        let (ip, suffix) = rest.split_once(']')?;
        ip.parse::<Ipv6Addr>().ok()?;
        (
            ip,
            if suffix.is_empty() {
                default_port
            } else {
                suffix.strip_prefix(':')?.parse().ok()?
            },
        )
    } else if value.parse::<Ipv6Addr>().is_ok() {
        (value, default_port)
    } else if let Some((host, port)) = value.rsplit_once(':') {
        (host, port.parse().ok()?)
    } else {
        (value, default_port)
    };
    let host = canonical(host)?;
    if port == 0 {
        return None;
    }
    Some((host, port))
}

fn canonical(host: &str) -> Option<String> {
    let host = host.strip_suffix('.').unwrap_or(host);
    if let Ok(ip) = host.parse::<std::net::IpAddr>() {
        return Some(ip.to_canonical().to_string());
    }
    let host = idna::domain_to_ascii(host).ok()?.to_ascii_lowercase();
    (host == "localhost" || is_valid_hostname(&host)).then_some(host)
}

fn finish_host(s: &str) -> Result<String, String> {
    if let Ok(ip) = s.parse::<std::net::IpAddr>() {
        let mapped_loopback = matches!(ip, std::net::IpAddr::V6(v6) if v6.to_ipv4_mapped().is_some_and(|a| a.is_loopback()));
        if ip.is_loopback() || mapped_loopback {
            return Err("Cannot block loopback".into());
        }
        return Ok(ip.to_string());
    }
    if s == "localhost" || s.ends_with(".localhost") || psl::suffix_str(s) == Some(s) {
        return Err("Choose a domain below a public suffix".into());
    }
    Ok(s.to_owned())
}

/// Host başlığı / SNI / CONNECT hedefi için toleranslı temizlik.
pub fn normalize_host(input: &str) -> String {
    authority_parts(input.trim(), 80)
        .map(|(host, _)| host)
        .unwrap_or_default()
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
            && l.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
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

#[cfg(test)]
mod boundaries {
    use super::*;
    #[test]
    fn canonical_input_and_policy_agree() {
        assert_eq!(
            normalize("https://Example.com/path@wrong.net").unwrap(),
            "example.com"
        );
        assert_eq!(
            normalize_host("BÜCHER.de."),
            normalize("bücher.de").unwrap()
        );
        assert!(normalize("127.10.20.30").is_err());
        assert!(normalize("github.io").is_err());
        assert!(authority_parts("[::1]:oops", 80).is_none());
        assert_eq!(normalize_host("[2001:0db8::1]"), "2001:db8::1");
    }
}

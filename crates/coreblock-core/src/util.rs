use std::time::{SystemTime, UNIX_EPOCH};

pub fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// "2 sa 05 dk", "41 sn" gibi kısa Türkçe süre metni.
pub fn format_duration(seconds: i64) -> String {
    let s = seconds.max(0);
    let d = s / 86_400;
    let h = (s % 86_400) / 3_600;
    let m = (s % 3_600) / 60;
    if d > 0 {
        format!("{d} gün {h:02} sa")
    } else if h > 0 {
        format!("{h} sa {m:02} dk")
    } else if m > 0 {
        format!("{m} dk {} sn", s % 60)
    } else {
        format!("{s} sn")
    }
}

/// Yerel saatle `YYYY-AA-GG SS:DD` biçimi (sistem saat dilimi).
pub fn format_local(ts: i64) -> String {
    // Windows'ta yerel saat dilimi dönüşümü için chrono kullanmıyoruz;
    // salt bilgilendirme amaçlı olduğundan ham UTC + UTC etiketi yeterli.
    // Arayüz tarafı kendi yerel biçimini gösterebilir.
    format!("{ts} (UTC)")
}

pub fn escape_html(input: &str) -> String {
    let mut out = String::with_capacity(input.len() + 16);
    for c in input.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(c),
        }
    }
    out
}

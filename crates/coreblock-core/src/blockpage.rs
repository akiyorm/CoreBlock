use std::fs;
use std::path::Path;

use crate::util::{escape_html, format_duration};

pub const DEFAULT_TEXT: &str = "Bu alan adı CoreBlock tarafından engellendi.

Buraya kendi mesajını yazabilirsin:
C:\\ProgramData\\CoreBlock\\text\\block.txt

Engeli kaldırmak için uygulamayı aç ve kilit ekranındaki adımları izle.";

const MAX_TEXT_BYTES: u64 = 1024 * 1024;

const TEMPLATE: &str = r#"<!doctype html>
<html lang="tr">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<meta http-equiv="Content-Security-Policy" content="default-src 'none'; style-src 'unsafe-inline'">
<title>CoreBlock &middot; Engellendi</title>
<style>
  :root { color-scheme: dark; }
  * { box-sizing: border-box; }
  body {
    margin: 0; min-height: 100vh; display: flex; align-items: center; justify-content: center;
    background: radial-gradient(1200px 600px at 50% -10%, #1d2a44 0%, #0b0f17 55%, #070a10 100%);
    color: #e8eefc; font-family: "Segoe UI", system-ui, -apple-system, sans-serif; padding: 24px;
  }
  .card {
    width: min(720px, 100%); background: rgba(16, 23, 38, .88); border: 1px solid #26334d;
    border-radius: 16px; padding: 28px 30px 24px; box-shadow: 0 24px 80px rgba(0,0,0,.55);
  }
  .badge {
    display: inline-flex; align-items: center; gap: 8px; font-size: 12px; letter-spacing: .12em;
    text-transform: uppercase; color: #ffb4a8; background: rgba(255, 92, 72, .12);
    border: 1px solid rgba(255, 92, 72, .35); padding: 6px 10px; border-radius: 999px;
  }
  .dot { width: 7px; height: 7px; border-radius: 50%; background: #ff5c48; box-shadow: 0 0 12px #ff5c48; }
  h1 { font-size: 24px; margin: 18px 0 4px; font-weight: 650; }
  .domain { color: #7fb3ff; font-family: ui-monospace, "Cascadia Mono", Consolas, monospace; word-break: break-all; }
  .rule { height: 1px; background: linear-gradient(90deg, #2b3b5a, transparent); margin: 20px 0; }
  .text {
    white-space: pre-wrap; word-wrap: break-word; font-size: 15.5px; line-height: 1.65;
    color: #d7e1f5; font-family: "Segoe UI", system-ui, sans-serif;
    max-height: 46vh; overflow: auto; padding-right: 6px;
  }
  .footer { margin-top: 22px; display: flex; gap: 12px; flex-wrap: wrap; align-items: center; justify-content: space-between; }
  .hint { font-size: 12.5px; color: #8fa0bd; }
  .lock { font-size: 12.5px; color: #ffd18a; }
  .brand { font-size: 12.5px; color: #6f7f9c; letter-spacing: .08em; }
</style>
</head>
<body>
  <main class="card">
    <span class="badge"><span class="dot"></span> CoreBlock</span>
    <h1>Bu site engellendi</h1>
    <div class="domain">{{DOMAIN}}</div>
    <div class="rule"></div>
    <div class="text">{{TEXT}}</div>
    <div class="footer">
      <span class="hint">Bu sayfa bilgisayarında çalışan CoreBlock servisi tarafından gösterildi.</span>
      <span class="lock">{{LOCK}}</span>
    </div>
    <div class="footer"><span class="brand">COREBLOCK &middot; YEREL ENGELLEME</span></div>
  </main>
</body>
</html>
"#;

/// Metin dosyasını okur; UTF-8/UTF-16 BOM algılar, 1 MB ile sınırlar.
pub fn read_text(path: Option<&str>) -> String {
    let Some(path) = path.map(str::trim).filter(|p| !p.is_empty()) else {
        return DEFAULT_TEXT.to_string();
    };
    let path = Path::new(path);
    let Ok(meta) = fs::metadata(path) else {
        return DEFAULT_TEXT.to_string();
    };
    if !meta.is_file() {
        return DEFAULT_TEXT.to_string();
    }
    if meta.len() > MAX_TEXT_BYTES {
        return format!(
            "{} [metin dosyası 1 MB sınırını aştığı için kısaltıldı]",
            DEFAULT_TEXT
        );
    }
    let Ok(bytes) = fs::read(path) else {
        return DEFAULT_TEXT.to_string();
    };
    decode_text(&bytes)
}

fn decode_text(bytes: &[u8]) -> String {
    if bytes.starts_with(&[0xEF, 0xBB, 0xBF]) {
        return String::from_utf8_lossy(&bytes[3..]).to_string();
    }
    if bytes.starts_with(&[0xFF, 0xFE]) {
        return decode_utf16(&bytes[2..], true);
    }
    if bytes.starts_with(&[0xFE, 0xFF]) {
        return decode_utf16(&bytes[2..], false);
    }
    String::from_utf8_lossy(bytes).to_string()
}

fn decode_utf16(bytes: &[u8], little_endian: bool) -> String {
    let units: Vec<u16> = bytes
        .chunks_exact(2)
        .map(|c| {
            if little_endian {
                u16::from_le_bytes([c[0], c[1]])
            } else {
                u16::from_be_bytes([c[0], c[1]])
            }
        })
        .collect();
    String::from_utf16_lossy(&units)
}

pub fn render(domain: &str, text: &str, locked_until: Option<i64>, now: i64) -> String {
    let lock = match locked_until {
        Some(until) if until > now => {
            format!("Kilit: {} sonra açılabilir", format_duration(until - now))
        }
        _ => String::new(),
    };
    TEMPLATE
        .replace("{{DOMAIN}}", &escape_html(domain))
        .replace("{{TEXT}}", &escape_html(text))
        .replace("{{LOCK}}", &escape_html(&lock))
}

/// Proxy'nin ürettiği küçük yardımcı sayfalar (sağlık, hata).
pub fn simple_page(title: &str, body: &str) -> String {
    format!(
        "<!doctype html><html lang=\"tr\"><head><meta charset=\"utf-8\">\
         <meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\
         <title>{t}</title><style>body{{background:#0b0f17;color:#e8eefc;\
         font-family:'Segoe UI',system-ui,sans-serif;display:flex;min-height:100vh;\
         align-items:center;justify-content:center;margin:0}}main{{max-width:640px;\
         padding:28px;background:#101726;border:1px solid #26334d;border-radius:14px}}\
         code{{color:#7fb3ff}}</style></head><body><main><h1>{t}</h1><p>{b}</p></main></body></html>",
        t = escape_html(title),
        b = escape_html(body)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escapes_script_tags() {
        let html = render("abc1.com", "<script>alert(1)</script>", None, 0);
        assert!(!html.contains("<script>alert(1)</script>"));
        assert!(html.contains("&lt;script&gt;"));
    }
}

use std::io::{self, Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use coreblock_core::blockpage;
use coreblock_core::domain;
use coreblock_core::util::unix_now;

use crate::app::App;
use crate::sni;
use crate::upstream::{self, UpstreamTarget};

const MAX_HEAD: usize = 64 * 1024;
const MAX_INITIAL_TLS: usize = 16 * 1024;

pub fn start(app: Arc<App>) -> io::Result<()> {
    let port = app.proxy_port();
    let listener = TcpListener::bind(("127.0.0.1", port))?;
    app.log
        .info(&format!("Yerel proxy dinleniyor: 127.0.0.1:{port}"));

    thread::Builder::new()
        .name("cb-proxy".to_string())
        .spawn(move || {
            for incoming in listener.incoming() {
                match incoming {
                    Ok(stream) => {
                        let app = app.clone();
                        let _ = thread::Builder::new()
                            .name("cb-conn".to_string())
                            .spawn(move || {
                                if let Err(err) = handle(&app, stream) {
                                    if cfg!(debug_assertions) {
                                        eprintln!("proxy bağlantı hatası: {err}");
                                    }
                                }
                            });
                    }
                    Err(err) => {
                        app.log.warn(&format!("Bağlantı kabul edilemedi: {err}"));
                        thread::sleep(Duration::from_millis(100));
                    }
                }
            }
        })?;
    Ok(())
}

enum Parsed {
    Connect {
        host: String,
        port: u16,
    },
    Http {
        method: String,
        path: String,
        version: String,
        host: String,
        port: u16,
        body_offset: usize,
    },
}

fn handle(app: &Arc<App>, mut client: TcpStream) -> io::Result<()> {
    let _ = client.set_nodelay(true);
    client.set_read_timeout(Some(Duration::from_secs(30)))?;

    let head = read_head(&mut client)?;
    if head.is_empty() {
        return Ok(());
    }

    let parsed = match parse_request(&head) {
        Ok(parsed) => parsed,
        Err(message) => {
            let page = blockpage::simple_page("Geçersiz istek", &message);
            return write_html(&mut client, 400, "Bad Request", &page);
        }
    };

    match parsed {
        Parsed::Connect { host, port } => handle_connect(app, client, &host, port),
        Parsed::Http {
            method,
            path,
            version,
            host,
            port,
            body_offset,
        } => handle_http(
            app,
            client,
            head,
            body_offset,
            &method,
            &path,
            &version,
            &host,
            port,
        ),
    }
}

fn read_head(stream: &mut TcpStream) -> io::Result<Vec<u8>> {
    let mut buf = Vec::with_capacity(4096);
    let mut chunk = [0u8; 4096];
    loop {
        let n = stream.read(&mut chunk)?;
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&chunk[..n]);
        if find_header_end(&buf).is_some() {
            break;
        }
        if buf.len() > MAX_HEAD {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "istek başlığı çok büyük",
            ));
        }
    }
    Ok(buf)
}

fn find_header_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4)
        .position(|window| window == b"\r\n\r\n")
        .map(|pos| pos + 4)
}

fn parse_request(head: &[u8]) -> Result<Parsed, String> {
    let header_end = find_header_end(head).ok_or("İstek başlığı tamamlanmadı.")?;

    let mut headers = [httparse::EMPTY_HEADER; 64];
    let mut request = httparse::Request::new(&mut headers);
    request
        .parse(head)
        .map_err(|_| "İstek ayrıştırılamadı.".to_string())?;

    let method = request.method.ok_or("Metot yok.")?.to_string();
    let target = request.path.ok_or("Hedef yok.")?.to_string();
    let version = match request.version {
        Some(0) => "HTTP/1.0",
        _ => "HTTP/1.1",
    }
    .to_string();

    if method.eq_ignore_ascii_case("CONNECT") {
        let (host, port) = split_host_port(&target, 443)
            .ok_or_else(|| "CONNECT hedefi geçersiz.".to_string())?;
        if !domain::is_valid_hostname(&host) {
            return Err("Geçersiz alan adı.".to_string());
        }
        return Ok(Parsed::Connect { host, port });
    }

    let host_header = request
        .headers
        .iter()
        .find(|h| h.name.eq_ignore_ascii_case("host"))
        .map(|h| String::from_utf8_lossy(h.value).to_string());

    if let Some(rest) = target.strip_prefix("http://") {
        let (authority, path) = match rest.find('/') {
            Some(index) => (&rest[..index], &rest[index..]),
            None => (rest, "/"),
        };
        let authority = authority.rsplit('@').next().unwrap_or(authority);
        let (host, port) = split_host_port(authority, 80)
            .ok_or_else(|| "Adres geçersiz.".to_string())?;
        if !domain::is_valid_hostname(&host) {
            return Err("Geçersiz alan adı.".to_string());
        }
        return Ok(Parsed::Http {
            method,
            path: path.to_string(),
            version,
            host,
            port,
            body_offset: header_end,
        });
    }

    if target.starts_with("https://") {
        return Err("HTTPS istekleri CONNECT ile gelmeli.".to_string());
    }

    let host_header = host_header.ok_or("Host başlığı yok.")?;
    let (host, port) =
        split_host_port(&host_header, 80).ok_or_else(|| "Host başlığı geçersiz.".to_string())?;
    if !domain::is_valid_hostname(&host) {
        return Err("Geçersiz alan adı.".to_string());
    }
    Ok(Parsed::Http {
        method,
        path: target,
        version,
        host,
        port,
        body_offset: header_end,
    })
}

fn split_host_port(value: &str, default_port: u16) -> Option<(String, u16)> {
    let value = value.trim();
    if value.is_empty() {
        return None;
    }
    if let Some(rest) = value.strip_prefix('[') {
        let end = rest.find(']')?;
        let host = rest[..end].to_string();
        let port = rest[end + 1..]
            .strip_prefix(':')
            .and_then(|p| p.parse().ok())
            .unwrap_or(default_port);
        return Some((host, port));
    }
    if let Some((host, port)) = value.rsplit_once(':') {
        if !host.is_empty() && !port.is_empty() && port.chars().all(|c| c.is_ascii_digit()) {
            return Some((host.to_string(), port.parse().ok()?));
        }
    }
    Some((value.to_string(), default_port))
}

fn handle_connect(app: &Arc<App>, mut client: TcpStream, host: &str, port: u16) -> io::Result<()> {
    if app.is_blocked(host) {
        app.note_block(host);
        return write_block_page(app, &mut client, host);
    }

    let preferred = app
        .upstream_target()
        .unwrap_or(UpstreamTarget::Direct);
    let mut server = match upstream::connect(&preferred, host, port) {
        Ok(stream) => stream,
        Err(err) => {
            app.invalidate_upstream();
            if preferred != UpstreamTarget::Direct {
                match upstream::connect(&UpstreamTarget::Direct, host, port) {
                    Ok(stream) => stream,
                    Err(_) => {
                        return write_error_page(
                            &mut client,
                            502,
                            "Bağlantı kurulamadı",
                            &format!("{host}:{port} için tünel açılamadı: {err}"),
                        )
                    }
                }
            } else {
                return write_error_page(
                    &mut client,
                    502,
                    "Bağlantı kurulamadı",
                    &format!("{host}:{port} için tünel açılamadı: {err}"),
                );
            }
        }
    };

    client.write_all(b"HTTP/1.1 200 Connection Established\r\nProxy-Agent: CoreBlock\r\n\r\n")?;

    client.set_read_timeout(Some(Duration::from_secs(10)))?;
    let initial = sni::capture_initial(&mut client, MAX_INITIAL_TLS)?;
    if !initial.is_empty() {
        if let Some(sni_host) = sni::extract_sni(&initial) {
            if app.is_blocked(&sni_host) {
                app.note_block(&sni_host);
                let _ = client.shutdown(Shutdown::Both);
                let _ = server.shutdown(Shutdown::Both);
                return Ok(());
            }
        }
        server.write_all(&initial)?;
    }

    client.set_read_timeout(None)?;
    server.set_read_timeout(None)?;
    relay(client, server)
}

#[allow(clippy::too_many_arguments)]
fn handle_http(
    app: &Arc<App>,
    mut client: TcpStream,
    head: Vec<u8>,
    body_offset: usize,
    method: &str,
    path: &str,
    version: &str,
    host: &str,
    port: u16,
) -> io::Result<()> {
    if is_local_host(host) && port == app.proxy_port() {
        return serve_local(app, &mut client, path);
    }

    if app.is_blocked(host) {
        app.note_block(host);
        return write_block_page(app, &mut client, host);
    }

    let preferred = app
        .upstream_target()
        .unwrap_or(UpstreamTarget::Direct);
    let mut server = match upstream::connect(&preferred, host, port) {
        Ok(stream) => stream,
        Err(err) => {
            app.invalidate_upstream();
            match upstream::connect(&UpstreamTarget::Direct, host, port) {
                Ok(stream) => stream,
                Err(_) => {
                    return write_error_page(
                        &mut client,
                        502,
                        "Bağlantı kurulamadı",
                        &format!("{host}:{port} adresine ulaşılamadı: {err}"),
                    )
                }
            }
        }
    };

    let rebuilt = rebuild_http_request(&head[..body_offset], method, path, version);
    server.write_all(&rebuilt)?;
    if body_offset < head.len() {
        server.write_all(&head[body_offset..])?;
    }

    client.set_read_timeout(None)?;
    server.set_read_timeout(None)?;
    relay(client, server)
}

fn rebuild_http_request(head: &[u8], method: &str, path: &str, version: &str) -> Vec<u8> {
    let mut headers = [httparse::EMPTY_HEADER; 64];
    let mut request = httparse::Request::new(&mut headers);
    let _ = request.parse(head);

    let mut out = Vec::with_capacity(head.len() + 32);
    out.extend_from_slice(format!("{method} {path} {version}\r\n").as_bytes());
    for header in request.headers.iter() {
        let name = header.name;
        if name.eq_ignore_ascii_case("proxy-connection")
            || name.eq_ignore_ascii_case("connection")
            || name.eq_ignore_ascii_case("proxy-authorization")
        {
            continue;
        }
        out.extend_from_slice(name.as_bytes());
        out.extend_from_slice(b": ");
        out.extend_from_slice(header.value);
        out.extend_from_slice(b"\r\n");
    }
    out.extend_from_slice(b"Connection: close\r\n\r\n");
    out
}

fn is_local_host(host: &str) -> bool {
    matches!(host, "127.0.0.1" | "localhost" | "::1")
}

fn serve_local(app: &Arc<App>, client: &mut TcpStream, path: &str) -> io::Result<()> {
    let (path_only, query) = path.split_once('?').unwrap_or((path, ""));
    match path_only {
        "/__coreblock/health" => {
            let body = format!(
                "{{\"ok\":true,\"version\":\"{}\",\"port\":{}}}",
                coreblock_core::VERSION,
                app.proxy_port()
            );
            write_body(client, 200, "OK", "application/json; charset=utf-8", &body)
        }
        "/__coreblock/blocked" => {
            let requested = query_param(query, "d").unwrap_or_default();
            let requested = domain::normalize_host(&requested);
            let requested = if requested.is_empty() {
                "bilinmeyen".to_string()
            } else {
                requested
            };
            let cfg = app.config();
            let text = blockpage::read_text(cfg.block_text_path.as_deref());
            let html = blockpage::render(&requested, &text, cfg.lock.locked_until, unix_now());
            write_html(client, 200, "OK", &html)
        }
        _ => write_html(
            client,
            200,
            "OK",
            &blockpage::simple_page(
                "CoreBlock",
                "Yerel servis çalışıyor. Engellenen bir alan adına gittiğinde bu sayfa gösterilir.",
            ),
        ),
    }
}

fn query_param<'a>(query: &'a str, key: &str) -> Option<String> {
    query.split('&').find_map(|pair| {
        let (name, value) = pair.split_once('=')?;
        if name == key {
            Some(percent_decode(value))
        } else {
            None
        }
    })
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'%' if i + 2 < bytes.len() => {
                let hex = &input[i + 1..i + 3];
                if let Ok(value) = u8::from_str_radix(hex, 16) {
                    out.push(value);
                    i += 3;
                    continue;
                }
                out.push(bytes[i]);
            }
            b'+' => out.push(b' '),
            other => out.push(other),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).to_string()
}

fn write_block_page(app: &Arc<App>, client: &mut TcpStream, host: &str) -> io::Result<()> {
    let cfg = app.config();
    let text = blockpage::read_text(cfg.block_text_path.as_deref());
    let html = blockpage::render(host, &text, cfg.lock.locked_until, unix_now());
    write_html(client, 403, "Forbidden", &html)
}

fn write_error_page(
    client: &mut TcpStream,
    code: u16,
    title: &str,
    detail: &str,
) -> io::Result<()> {
    let page = blockpage::simple_page(title, detail);
    write_html(client, code, title, &page)
}

fn write_html(client: &mut TcpStream, code: u16, reason: &str, body: &str) -> io::Result<()> {
    write_body(
        client,
        code,
        reason,
        "text/html; charset=utf-8",
        body,
    )
}

fn write_body(
    client: &mut TcpStream,
    code: u16,
    reason: &str,
    content_type: &str,
    body: &str,
) -> io::Result<()> {
    let head = format!(
        "HTTP/1.1 {code} {reason}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\n\
         Cache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\nConnection: close\r\n\r\n",
        body.len()
    );
    client.write_all(head.as_bytes())?;
    client.write_all(body.as_bytes())?;
    client.flush()
}

fn relay(client: TcpStream, server: TcpStream) -> io::Result<()> {
    let mut client_read = client.try_clone()?;
    let mut server_write = server.try_clone()?;
    let upstream_thread = thread::spawn(move || {
        let _ = io::copy(&mut client_read, &mut server_write);
        let _ = server_write.shutdown(Shutdown::Write);
    });

    let mut server_read = server.try_clone()?;
    let mut client_write = client.try_clone()?;
    let _ = io::copy(&mut server_read, &mut client_write);
    let _ = client_write.shutdown(Shutdown::Write);

    let _ = upstream_thread.join();
    let _ = client.shutdown(Shutdown::Both);
    let _ = server.shutdown(Shutdown::Both);
    Ok(())
}

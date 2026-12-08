use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use coreblock_core::blockpage;
use coreblock_core::domain;

use crate::app::App;
use crate::sni;

const MAX_HEAD: usize = 64 * 1024;
const MAX_INITIAL_TLS: usize = 16 * 1024;

pub fn start(app: Arc<App>) -> io::Result<thread::JoinHandle<()>> {
    let port = app.proxy_port();
    let listener = TcpListener::bind(("127.0.0.1", port))?;
    app.log
        .info(&format!("Yerel proxy dinleniyor: 127.0.0.1:{port}"));

    listener.set_nonblocking(true)?;
    app.proxy_ready
        .store(true, std::sync::atomic::Ordering::Release);
    thread::Builder::new()
        .name("cb-proxy".into())
        .spawn(move || {
            let mut workers: Vec<(TcpStream, thread::JoinHandle<()>)> = Vec::new();
            while !app.shutdown.load(std::sync::atomic::Ordering::Acquire) {
                workers.retain(|(_, w)| !w.is_finished());
                match listener.accept() {
                    Ok((stream, _)) if workers.len() < 128 => {
                        let Ok(control) = stream.try_clone() else {
                            continue;
                        };
                        let app = app.clone();
                        if let Ok(w) =
                            thread::Builder::new()
                                .name("cb-conn".into())
                                .spawn(move || {
                                    if let Err(e) = handle(&app, stream) {
                                        app.log.warn(&format!("Proxy connection ended: {e}"));
                                    }
                                })
                        {
                            workers.push((control, w));
                        }
                    }
                    Ok(_) => (),
                    Err(_) => thread::sleep(Duration::from_millis(10)),
                }
            }
            app.proxy_ready
                .store(false, std::sync::atomic::Ordering::Release);
            for (client, _) in &workers {
                let _ = client.shutdown(Shutdown::Both);
            }
            for (_, worker) in workers {
                let _ = worker.join();
            }
        })
}

enum Parsed {
    Connect {
        host: String,
        port: u16,
        body_offset: usize,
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
    client.set_nonblocking(false)?;
    let _ = client.set_nodelay(true);
    client.set_read_timeout(Some(Duration::from_secs(30)))?;
    client.set_write_timeout(Some(Duration::from_secs(30)))?;

    let head = read_head(&mut client, &app.shutdown)?;
    if head.is_empty() {
        return Ok(());
    }

    let parsed = match parse_request(&head) {
        Ok(parsed) => parsed,
        Err(message) => {
            let page = blockpage::simple_page("Bad request", &message);
            return write_html(&mut client, 400, "Bad Request", &page);
        }
    };

    match parsed {
        Parsed::Connect {
            host,
            port,
            body_offset,
        } => handle_connect(app, client, &host, port, &head[body_offset..]),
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

fn read_head(
    stream: &mut TcpStream,
    shutdown: &std::sync::atomic::AtomicBool,
) -> io::Result<Vec<u8>> {
    let deadline = std::time::Instant::now() + Duration::from_secs(15);
    let mut buf = Vec::with_capacity(4096);
    let mut chunk = [0u8; 4096];
    loop {
        if shutdown.load(std::sync::atomic::Ordering::Acquire) {
            return Err(io::ErrorKind::Interrupted.into());
        }
        let left = deadline
            .checked_duration_since(std::time::Instant::now())
            .filter(|d| !d.is_zero())
            .ok_or(io::ErrorKind::TimedOut)?;
        stream.set_read_timeout(Some(left.min(Duration::from_millis(250))))?;
        let n = match stream.read(&mut chunk) {
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
                ) =>
            {
                continue
            }
            result => result?,
        };
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&chunk[..n]);
        if let Some(end) = find_header_end(&buf) {
            if end > MAX_HEAD {
                return Err(io::ErrorKind::InvalidData.into());
            }
            break;
        }
        if buf.len() > MAX_HEAD {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Request headers too large",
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
    let header_end = find_header_end(head).ok_or("Incomplete headers.")?;

    let mut headers = [httparse::EMPTY_HEADER; 64];
    let mut request = httparse::Request::new(&mut headers);
    request
        .parse(head)
        .map_err(|_| "Invalid request.".to_string())?;

    let method = request.method.ok_or("Missing method.")?.to_string();
    let target = request.path.ok_or("Missing target.")?.to_string();
    let version = match request.version {
        Some(0) => "HTTP/1.0",
        _ => "HTTP/1.1",
    }
    .to_string();

    if method.eq_ignore_ascii_case("CONNECT") {
        let (host, port) = split_host_port(&target, 443)
            .ok_or_else(|| "Invalid CONNECT authority.".to_string())?;
        if host != "localhost" && !domain::is_valid_hostname(&host) {
            return Err("Invalid host.".to_string());
        }
        return Ok(Parsed::Connect {
            host,
            port,
            body_offset: header_end,
        });
    }

    if request
        .headers
        .iter()
        .filter(|h| h.name.eq_ignore_ascii_case("host"))
        .count()
        > 1
    {
        return Err("Duplicate Host header".into());
    }
    let host_header = request
        .headers
        .iter()
        .find(|h| h.name.eq_ignore_ascii_case("host"))
        .map(|h| String::from_utf8_lossy(h.value).to_string());

    if let Some(rest) = target.strip_prefix("http://") {
        let (authority, path) = match rest.find(['/', '?']) {
            Some(index) => (&rest[..index], &rest[index..]),
            None => (rest, "/"),
        };
        if authority.contains('@') {
            return Err("Invalid HTTP authority".into());
        }
        let (host, port) =
            split_host_port(authority, 80).ok_or_else(|| "Invalid authority.".to_string())?;
        if host != "localhost" && !domain::is_valid_hostname(&host) {
            return Err("Invalid host.".to_string());
        }
        return Ok(Parsed::Http {
            method,
            path: if path.starts_with('?') {
                format!("/{path}")
            } else {
                path.into()
            },
            version,
            host,
            port,
            body_offset: header_end,
        });
    }

    if !target.starts_with('/') {
        return Err("Unsupported request target.".to_string());
    }

    let host_header = host_header.ok_or("Missing Host header.")?;
    let (host, port) =
        split_host_port(&host_header, 80).ok_or_else(|| "Invalid Host header.".to_string())?;
    if host != "localhost" && !domain::is_valid_hostname(&host) {
        return Err("Invalid host.".to_string());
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
    domain::authority_parts(value, default_port)
}

fn handle_connect(
    app: &Arc<App>,
    mut client: TcpStream,
    host: &str,
    port: u16,
    prefetched: &[u8],
) -> io::Result<()> {
    if app.is_blocked(host) {
        app.note_block(host);
        return write_block_page(app, &mut client, host);
    }

    let mut server = match app.connect(host, port) {
        Ok(s) => s,
        Err(e) => return write_error_page(&mut client, 502, "Bad Gateway", &e.to_string()),
    };

    let flow = app.track(host, &client, &server)?;
    client.write_all(b"HTTP/1.1 200 Connection Established\r\nProxy-Agent: CoreBlock\r\n\r\n")?;

    let mut downstream = server.try_clone()?;
    let mut output = client.try_clone()?;
    downstream.set_read_timeout(Some(Duration::from_secs(60)))?;
    output.set_write_timeout(Some(Duration::from_secs(30)))?;
    thread::scope(|scope| -> io::Result<()> {
        scope.spawn(move || {
            let _ = io::copy(&mut downstream, &mut output);
            let _ = output.shutdown(Shutdown::Write);
        });
        let result = (|| {
            let initial = sni::capture_initial(&mut client, prefetched, MAX_INITIAL_TLS)?;
            if let Some(host) = sni::inspect(&initial)? {
                if !flow.allow_sni(&host) {
                    app.note_block(&host);
                    return Err(io::ErrorKind::PermissionDenied.into());
                }
            }
            client.set_read_timeout(Some(Duration::from_secs(60)))?;
            server.write_all(&initial)?;
            io::copy(&mut client, &mut server)?;
            Ok(())
        })();
        let _ = server.shutdown(if result.is_ok() {
            Shutdown::Write
        } else {
            Shutdown::Both
        });
        result
    })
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
        return serve_local(app, &mut client, method, path);
    }

    if app.is_blocked(host) {
        app.note_block(host);
        return write_block_page(app, &mut client, host);
    }

    let (rebuilt, body, expect) =
        match rebuild_http_request(&head[..body_offset], method, path, version, host, port) {
            Ok(parts) => parts,
            Err(_) => {
                return write_error_page(&mut client, 400, "Bad Request", "Invalid request framing")
            }
        };
    let mut server = match app.connect(host, port) {
        Ok(s) => s,
        Err(e) => return write_error_page(&mut client, 502, "Bad Gateway", &e.to_string()),
    };
    let _flow = app.track(host, &client, &server)?;
    server.write_all(&rebuilt)?;
    if expect {
        client.write_all(b"HTTP/1.1 100 Continue\r\n\r\n")?;
    }
    client.set_read_timeout(Some(Duration::from_secs(30)))?;
    client.set_write_timeout(Some(Duration::from_secs(30)))?;
    let upload = Upload {
        stream: &mut client,
        deadline: std::time::Instant::now() + Duration::from_secs(300),
    };
    let mut input = BufReader::new(head[body_offset..].chain(upload));
    match body {
        Body::Length(len) => copy_exact(&mut input, &mut server, len)?,
        Body::Chunked => forward_chunks(&mut input, &mut server)?,
    }
    server.shutdown(Shutdown::Write)?;
    io::copy(&mut server, &mut client)?;
    Ok(())
}

struct Upload<'a> {
    stream: &'a mut TcpStream,
    deadline: std::time::Instant,
}
impl Read for Upload<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let left = self
            .deadline
            .checked_duration_since(std::time::Instant::now())
            .filter(|d| !d.is_zero())
            .ok_or(io::ErrorKind::TimedOut)?;
        self.stream
            .set_read_timeout(Some(left.min(Duration::from_secs(30))))?;
        self.stream.read(buf)
    }
}

enum Body {
    Length(u64),
    Chunked,
}

fn rebuild_http_request(
    head: &[u8],
    method: &str,
    path: &str,
    version: &str,
    host: &str,
    port: u16,
) -> io::Result<(Vec<u8>, Body, bool)> {
    let invalid = || io::Error::from(io::ErrorKind::InvalidData);
    let mut headers = [httparse::EMPTY_HEADER; 64];
    let mut request = httparse::Request::new(&mut headers);
    request.parse(head).map_err(|_| invalid())?;
    let mut authority = if host.contains(':') {
        format!("[{host}]")
    } else {
        host.into()
    };
    if port != 80 {
        authority.push_str(&format!(":{port}"));
    }
    let mut out = format!("{method} {path} {version}\r\nHost: {authority}\r\n").into_bytes();
    let mut length = None;
    let mut chunked = false;
    let mut expect = false;
    let mut hop = vec![
        "host",
        "connection",
        "keep-alive",
        "te",
        "trailer",
        "upgrade",
        "proxy-connection",
        "proxy-authorization",
        "expect",
    ];
    for h in request
        .headers
        .iter()
        .filter(|h| h.name.eq_ignore_ascii_case("connection"))
    {
        for token in std::str::from_utf8(h.value)
            .map_err(|_| invalid())?
            .split(',')
            .map(str::trim)
        {
            if ["content-length", "transfer-encoding", "host"]
                .iter()
                .any(|s| token.eq_ignore_ascii_case(s))
            {
                return Err(invalid());
            }
            hop.push(token);
        }
    }
    for h in request.headers.iter() {
        if h.name.eq_ignore_ascii_case("content-length") {
            let text = std::str::from_utf8(h.value).map_err(|_| invalid())?;
            if length.is_some() || !text.bytes().all(|b| b.is_ascii_digit()) {
                return Err(invalid());
            }
            length = Some(text.parse::<u64>().map_err(|_| invalid())?);
        }
        if h.name.eq_ignore_ascii_case("transfer-encoding") {
            if chunked || !h.value.eq_ignore_ascii_case(b"chunked") {
                return Err(invalid());
            }
            chunked = true;
        }
        if h.name.eq_ignore_ascii_case("expect") {
            if !h.value.eq_ignore_ascii_case(b"100-continue") {
                return Err(invalid());
            }
            expect = true;
        }
        if hop.iter().any(|s| h.name.eq_ignore_ascii_case(s)) {
            continue;
        }
        out.extend_from_slice(h.name.as_bytes());
        out.extend_from_slice(b": ");
        out.extend_from_slice(h.value);
        out.extend_from_slice(b"\r\n");
    }
    if chunked && length.is_some() {
        return Err(invalid());
    }
    out.extend_from_slice(b"Connection: close\r\n\r\n");
    Ok((
        out,
        if chunked {
            Body::Chunked
        } else {
            Body::Length(length.unwrap_or(0))
        },
        expect,
    ))
}

fn copy_exact(input: &mut impl Read, output: &mut impl Write, len: u64) -> io::Result<()> {
    if io::copy(&mut input.take(len), output)? != len {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    Ok(())
}

fn forward_chunks(input: &mut impl BufRead, output: &mut impl Write) -> io::Result<()> {
    let mut line = Vec::new();
    loop {
        line.clear();
        input.take(8192).read_until(b'\n', &mut line)?;
        let Ok(httparse::Status::Complete((used, size))) = httparse::parse_chunk_size(&line) else {
            return Err(io::ErrorKind::InvalidData.into());
        };
        if used != line.len() {
            return Err(io::ErrorKind::InvalidData.into());
        }
        if size == 0 {
            let mut budget = MAX_HEAD;
            loop {
                line.clear();
                input.take(budget as u64).read_until(b'\n', &mut line)?;
                if !line.ends_with(b"\r\n") {
                    return Err(io::ErrorKind::InvalidData.into());
                }
                budget -= line.len();
                if line == b"\r\n" {
                    break;
                }
            }
            return output.write_all(b"0\r\n\r\n");
        }
        write!(output, "{size:x}\r\n")?;
        copy_exact(input, output, size)?;
        let mut crlf = [0; 2];
        input.read_exact(&mut crlf)?;
        if crlf != *b"\r\n" {
            return Err(io::ErrorKind::InvalidData.into());
        }
        output.write_all(&crlf)?;
    }
}

fn is_local_host(host: &str) -> bool {
    matches!(host, "127.0.0.1" | "localhost" | "::1")
}

fn serve_local(app: &Arc<App>, client: &mut TcpStream, method: &str, path: &str) -> io::Result<()> {
    if !matches!(method, "HEAD" | "GET") {
        return write_error_page(client, 405, "Method Not Allowed", "Use GET or HEAD");
    }
    let send = |client: &mut TcpStream, code, reason: &str, mime: &str, body: &str| {
        write_response(client, code, reason, mime, body, method == "HEAD")
    };
    let (path_only, query) = path.split_once('?').unwrap_or((path, ""));
    match path_only {
        "/__coreblock/health" => {
            let body = format!(
                "{{\"ok\":true,\"version\":\"{}\",\"port\":{}}}",
                coreblock_core::VERSION,
                app.proxy_port()
            );
            send(client, 200, "OK", "application/json; charset=utf-8", &body)
        }
        "/__coreblock/blocked" => {
            let requested = query_param(query, "d").unwrap_or_default();
            let requested = domain::normalize_host(&requested);
            let requested = if requested.is_empty() {
                "unknown".to_string()
            } else {
                requested
            };
            let html = app.block_page(&requested);
            send(client, 200, "OK", "text/html; charset=utf-8", &html)
        }
        _ => send(client, 404, "Not Found", "text/plain", "Not found"),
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
                if let Some(value) = std::str::from_utf8(&bytes[i + 1..i + 3])
                    .ok()
                    .and_then(|s| u8::from_str_radix(s, 16).ok())
                {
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
    let html = app.block_page(host);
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
    write_body(client, code, reason, "text/html; charset=utf-8", body)
}

fn write_body(
    client: &mut TcpStream,
    code: u16,
    reason: &str,
    content_type: &str,
    body: &str,
) -> io::Result<()> {
    write_response(client, code, reason, content_type, body, false)
}

fn write_response(
    client: &mut TcpStream,
    code: u16,
    reason: &str,
    content_type: &str,
    body: &str,
    head_only: bool,
) -> io::Result<()> {
    let head = format!(
        "HTTP/1.1 {code} {reason}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\n\
         Content-Security-Policy: default-src 'none'; style-src 'unsafe-inline'\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\nConnection: close\r\n\r\n",
        body.len()
    );
    client.write_all(head.as_bytes())?;
    if !head_only {
        client.write_all(body.as_bytes())?;
    }
    client.flush()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn canonical_target_and_query() {
        let req = b"GET http://example.com.?q=1 HTTP/1.1\r\nHost: example.com\r\n\r\n";
        let Parsed::Http { path, host, .. } = parse_request(req).unwrap() else {
            panic!()
        };
        assert_eq!((path.as_str(), host.as_str()), ("/?q=1", "example.com"));
        let (out, _, _) = rebuild_http_request(req, "GET", &path, "HTTP/1.1", &host, 80).unwrap();
        assert_eq!(
            String::from_utf8(out)
                .unwrap()
                .matches("Host: example.com")
                .count(),
            1
        );
        assert_eq!(percent_decode("%界"), "%界");
    }
    #[test]
    fn complete_chunked_message_leaves_next_bytes_unconsumed() {
        let mut input = &b"3\r\nabc\r\n0\r\n\r\nnext"[..];
        let mut out = Vec::new();
        forward_chunks(&mut input, &mut out).unwrap();
        assert_eq!(out, b"3\r\nabc\r\n0\r\n\r\n");
        assert_eq!(input, b"next");
    }
}

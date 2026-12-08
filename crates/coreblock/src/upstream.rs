use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr, TcpStream, ToSocketAddrs};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpstreamTarget {
    Direct,
    Socks5(SocketAddr),
}

impl UpstreamTarget {
    pub fn label(&self) -> String {
        match self {
            Self::Direct => "direct".to_string(),
            Self::Socks5(addr) => format!("socks5:{addr}"),
        }
    }
}

/// Shroudly motorunun varsayılan SOCKS5 port aralığını tarar.
pub fn scan_shroudly() -> Option<SocketAddr> {
    for port in 10808..=10828u16 {
        let addr = SocketAddr::from(([127, 0, 0, 1], port));
        if socks5_probe(addr, Duration::from_millis(90)) {
            return Some(addr);
        }
    }
    None
}

pub fn socks5_probe(addr: SocketAddr, timeout: Duration) -> bool {
    let Ok(mut stream) = TcpStream::connect_timeout(&addr, timeout) else {
        return false;
    };
    let deadline = Instant::now() + timeout;
    let _ = stream.set_write_timeout(Some(timeout));
    if stream.write_all(&[0x05, 0x01, 0x00]).is_err() {
        return false;
    }
    let mut reply = [0u8; 2];
    matches!(read_before(&mut stream, &mut reply, deadline), Ok(())) && reply == [0x05, 0x00]
}

pub fn connect(target: &UpstreamTarget, host: &str, port: u16) -> io::Result<TcpStream> {
    match target {
        UpstreamTarget::Direct => direct_connect(host, port),
        UpstreamTarget::Socks5(proxy) => socks5_connect(*proxy, host, port),
    }
}

pub fn direct_connect(host: &str, port: u16) -> io::Result<TcpStream> {
    let addrs: Vec<SocketAddr> = (host, port).to_socket_addrs()?.collect();
    let mut last_error = None;
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    for addr in addrs {
        let timeout = deadline
            .checked_duration_since(std::time::Instant::now())
            .filter(|d| !d.is_zero())
            .ok_or(io::ErrorKind::TimedOut)?;
        match TcpStream::connect_timeout(&addr, timeout) {
            Ok(stream) => {
                let _ = stream.set_nodelay(true);
                return Ok(stream);
            }
            Err(err) => last_error = Some(err),
        }
    }
    Err(last_error
        .unwrap_or_else(|| io::Error::new(io::ErrorKind::NotFound, "No address resolved")))
}

fn read_before(stream: &mut TcpStream, mut buf: &mut [u8], deadline: Instant) -> io::Result<()> {
    while !buf.is_empty() {
        let remaining = deadline
            .checked_duration_since(Instant::now())
            .filter(|duration| !duration.is_zero())
            .ok_or(io::ErrorKind::TimedOut)?;
        stream.set_read_timeout(Some(remaining))?;
        match stream.read(buf) {
            Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
            Ok(count) => buf = &mut buf[count..],
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

pub fn socks5_connect(proxy: SocketAddr, host: &str, port: u16) -> io::Result<TcpStream> {
    let mut stream = TcpStream::connect_timeout(&proxy, Duration::from_secs(5))?;
    let _ = stream.set_nodelay(true);
    let deadline = Instant::now() + Duration::from_secs(10);
    stream.set_write_timeout(Some(Duration::from_secs(10)))?;

    stream.write_all(&[0x05, 0x01, 0x00])?;
    let mut greeting = [0u8; 2];
    read_before(&mut stream, &mut greeting, deadline)?;
    if greeting != [0x05, 0x00] {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "SOCKS5 authentication required",
        ));
    }

    let mut request = vec![0x05, 0x01, 0x00];
    if let Ok(ip) = host.parse::<Ipv4Addr>() {
        request.push(0x01);
        request.extend_from_slice(&ip.octets());
    } else if let Ok(ip) = host.parse::<Ipv6Addr>() {
        request.push(0x04);
        request.extend_from_slice(&ip.octets());
    } else {
        let bytes = host.as_bytes();
        if bytes.len() > 255 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Domain too long",
            ));
        }
        request.push(0x03);
        request.push(bytes.len() as u8);
        request.extend_from_slice(bytes);
    }
    request.extend_from_slice(&port.to_be_bytes());
    stream.write_all(&request)?;

    let mut head = [0u8; 4];
    read_before(&mut stream, &mut head, deadline)?;
    if head[2] != 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Invalid SOCKS5 reserved field",
        ));
    }
    if head[0] != 0x05 || head[1] != 0x00 {
        return Err(io::Error::new(
            io::ErrorKind::ConnectionRefused,
            format!("SOCKS5 connection refused ({})", head[1]),
        ));
    }
    let skip = match head[3] {
        0x01 => 4 + 2,
        0x04 => 16 + 2,
        0x03 => {
            let mut len = [0u8; 1];
            read_before(&mut stream, &mut len, deadline)?;
            if len[0] == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "Empty SOCKS5 address",
                ));
            }
            len[0] as usize + 2
        }
        _ => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Invalid SOCKS5 response",
            ))
        }
    };
    let mut rest = vec![0u8; skip];
    read_before(&mut stream, &mut rest, deadline)?;

    stream.set_read_timeout(None)?;
    stream.set_write_timeout(None)?;
    Ok(stream)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn expired_reply_budget_leaves_buffered_data_unconsumed() {
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let mut peer = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (mut stream, _) = listener.accept().unwrap();
        peer.write_all(b"a").unwrap();
        let mut byte = [0];
        assert_eq!(
            read_before(&mut stream, &mut byte, Instant::now())
                .unwrap_err()
                .kind(),
            io::ErrorKind::TimedOut
        );
        read_before(
            &mut stream,
            &mut byte,
            Instant::now() + Duration::from_secs(1),
        )
        .unwrap();
        assert_eq!(byte, *b"a");
    }

    #[test]
    fn socks5_validates_reply_header() {
        for reserved in [0, 1] {
            let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
            let addr = listener.local_addr().unwrap();
            let worker = std::thread::spawn(move || {
                let (mut socket, _) = listener.accept().unwrap();
                let mut hello = [0; 3];
                socket.read_exact(&mut hello).unwrap();
                socket.write_all(&[5, 0]).unwrap();
                let mut req = [0; 10];
                socket.read_exact(&mut req).unwrap();
                socket
                    .write_all(&[5, 0, reserved, 1, 127, 0, 0, 1, 0, 80])
                    .unwrap();
            });
            assert_eq!(socks5_connect(addr, "127.0.0.1", 80).is_ok(), reserved == 0);
            worker.join().unwrap();
        }
    }
}

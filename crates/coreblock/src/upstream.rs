use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr, TcpStream, ToSocketAddrs};
use std::time::Duration;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpstreamTarget {
    Direct,
    Socks5(SocketAddr),
}

impl UpstreamTarget {
    pub fn label(&self) -> String {
        match self {
            Self::Direct => "direct".to_string(),
            Self::Socks5(addr) => format!("shroudly:{addr}"),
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
    let _ = stream.set_read_timeout(Some(timeout));
    let _ = stream.set_write_timeout(Some(timeout));
    if stream.write_all(&[0x05, 0x01, 0x00]).is_err() {
        return false;
    }
    let mut reply = [0u8; 2];
    matches!(stream.read_exact(&mut reply), Ok(())) && reply == [0x05, 0x00]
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
    for addr in addrs {
        match TcpStream::connect_timeout(&addr, Duration::from_secs(10)) {
            Ok(stream) => {
                let _ = stream.set_nodelay(true);
                return Ok(stream);
            }
            Err(err) => last_error = Some(err),
        }
    }
    Err(last_error.unwrap_or_else(|| {
        io::Error::new(io::ErrorKind::NotFound, "adres çözümlenemedi")
    }))
}

pub fn socks5_connect(proxy: SocketAddr, host: &str, port: u16) -> io::Result<TcpStream> {
    let mut stream = TcpStream::connect_timeout(&proxy, Duration::from_secs(5))?;
    let _ = stream.set_nodelay(true);
    stream.set_read_timeout(Some(Duration::from_secs(10)))?;
    stream.set_write_timeout(Some(Duration::from_secs(10)))?;

    stream.write_all(&[0x05, 0x01, 0x00])?;
    let mut greeting = [0u8; 2];
    stream.read_exact(&mut greeting)?;
    if greeting != [0x05, 0x00] {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "SOCKS5 sunucusu kimlik doğrulama istedi",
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
                "alan adı çok uzun",
            ));
        }
        request.push(0x03);
        request.push(bytes.len() as u8);
        request.extend_from_slice(bytes);
    }
    request.extend_from_slice(&port.to_be_bytes());
    stream.write_all(&request)?;

    let mut head = [0u8; 4];
    stream.read_exact(&mut head)?;
    if head[0] != 0x05 || head[1] != 0x00 {
        return Err(io::Error::new(
            io::ErrorKind::ConnectionRefused,
            format!("SOCKS5 bağlantısı reddedildi (kod {})", head[1]),
        ));
    }
    let skip = match head[3] {
        0x01 => 4 + 2,
        0x04 => 16 + 2,
        0x03 => {
            let mut len = [0u8; 1];
            stream.read_exact(&mut len)?;
            len[0] as usize + 2
        }
        _ => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "SOCKS5 yanıtı geçersiz",
            ))
        }
    };
    let mut rest = vec![0u8; skip];
    stream.read_exact(&mut rest)?;

    stream.set_read_timeout(None)?;
    stream.set_write_timeout(None)?;
    Ok(stream)
}

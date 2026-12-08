use std::io::{self, Read};
use std::net::TcpStream;

struct Cursor<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Cursor<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, pos: 0 }
    }

    fn remaining(&self) -> usize {
        self.bytes.len().saturating_sub(self.pos)
    }

    fn u8(&mut self) -> Option<u8> {
        let value = *self.bytes.get(self.pos)?;
        self.pos += 1;
        Some(value)
    }

    fn u16(&mut self) -> Option<u16> {
        let hi = self.u8()? as u16;
        let lo = self.u8()? as u16;
        Some((hi << 8) | lo)
    }

    fn take(&mut self, len: usize) -> Option<&'a [u8]> {
        let end = self.pos.checked_add(len)?;
        let slice = self.bytes.get(self.pos..end)?;
        self.pos = end;
        Some(slice)
    }

    fn skip(&mut self, len: usize) -> Option<()> {
        self.take(len).map(|_| ())
    }
}

/// TLS ClientHello içinden SNI alanını çıkarır. Bulunamazsa `None`.
pub fn extract_sni(buf: &[u8]) -> Option<String> {
    if buf.len() < 5 || buf[0] != 0x16 {
        return None;
    }
    let record_len = u16::from_be_bytes([buf[3], buf[4]]) as usize;
    let record = buf.get(5..5 + record_len)?;

    let mut cursor = Cursor::new(record);
    if cursor.u8()? != 0x01 {
        return None; // ClientHello değil
    }
    let handshake_len = ((cursor.u8()? as usize) << 16)
        | ((cursor.u8()? as usize) << 8)
        | (cursor.u8()? as usize);
    let body = cursor.take(handshake_len)?;

    let mut hello = Cursor::new(body);
    hello.skip(2 + 32)?; // legacy_version + random
    let session_len = hello.u8()? as usize;
    hello.skip(session_len)?;
    let cipher_len = hello.u16()? as usize;
    hello.skip(cipher_len)?;
    let compression_len = hello.u8()? as usize;
    hello.skip(compression_len)?;

    let extensions_len = hello.u16()? as usize;
    let extensions = hello.take(extensions_len)?;

    let mut ext = Cursor::new(extensions);
    while ext.remaining() >= 4 {
        let kind = ext.u16()?;
        let len = ext.u16()? as usize;
        let data = ext.take(len)?;
        if kind == 0x0000 {
            return parse_server_name(data);
        }
    }
    None
}

fn parse_server_name(data: &[u8]) -> Option<String> {
    let mut cursor = Cursor::new(data);
    let list_len = cursor.u16()? as usize;
    let list = cursor.take(list_len)?;

    let mut entries = Cursor::new(list);
    while entries.remaining() >= 3 {
        let kind = entries.u8()?;
        let len = entries.u16()? as usize;
        let name = entries.take(len)?;
        if kind == 0 {
            let host = std::str::from_utf8(name).ok()?.to_ascii_lowercase();
            return Some(host);
        }
    }
    None
}

/// CONNECT tüneli kurulduktan sonra istemcinin ilk TLS kaydını (ClientHello)
/// tamponlar. Böylece SNI, ilk baytlar sunucuya gitmeden denetlenebilir.
pub fn capture_initial(stream: &mut TcpStream, max: usize) -> io::Result<Vec<u8>> {
    let mut buf = Vec::with_capacity(2048);
    let mut chunk = [0u8; 4096];
    loop {
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
            Err(err)
                if err.kind() == io::ErrorKind::WouldBlock
                    || err.kind() == io::ErrorKind::TimedOut =>
            {
                break
            }
            Err(err) => return Err(err),
        }

        if buf.len() >= max {
            break;
        }
        if buf.len() >= 5 {
            if buf[0] != 0x16 {
                break; // TLS değil, olduğu gibi aktar
            }
            let record_len = u16::from_be_bytes([buf[3], buf[4]]) as usize;
            let total = 5 + record_len;
            if total > max || buf.len() >= total {
                break;
            }
        }
    }
    Ok(buf)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_non_tls() {
        assert!(extract_sni(b"GET / HTTP/1.1\r\n").is_none());
        assert!(extract_sni(&[0x16, 0x03, 0x01, 0x00]).is_none());
    }
}

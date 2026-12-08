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
pub fn inspect(buf: &[u8]) -> io::Result<Option<String>> {
    if buf.first() != Some(&22) {
        return Ok(None);
    }
    let record = handshake(buf)?.ok_or(io::ErrorKind::InvalidData)?;
    parse_hello(&record).ok_or_else(|| io::ErrorKind::InvalidData.into())
}

fn parse_hello(record: &[u8]) -> Option<Option<String>> {
    let mut cursor = Cursor::new(record);
    if cursor.u8()? != 0x01 {
        return None; // ClientHello değil
    }
    let handshake_len =
        ((cursor.u8()? as usize) << 16) | ((cursor.u8()? as usize) << 8) | (cursor.u8()? as usize);
    let body = cursor.take(handshake_len)?;

    let mut hello = Cursor::new(body);
    hello.skip(2 + 32)?; // legacy_version + random
    let session_len = hello.u8()? as usize;
    hello.skip(session_len)?;
    let cipher_len = hello.u16()? as usize;
    hello.skip(cipher_len)?;
    let compression_len = hello.u8()? as usize;
    hello.skip(compression_len)?;

    if hello.remaining() == 0 {
        return Some(None);
    }
    let extensions_len = hello.u16()? as usize;
    let extensions = hello.take(extensions_len)?;

    if hello.remaining() > 0 {
        return None;
    }
    let mut ext = Cursor::new(extensions);
    let mut sni = None;
    while ext.remaining() >= 4 {
        let kind = ext.u16()?;
        let len = ext.u16()? as usize;
        let data = ext.take(len)?;
        if kind == 0x0000 {
            if sni.is_some() {
                return None;
            }
            sni = Some(parse_server_name(data)?);
        }
    }
    (ext.remaining() == 0).then_some(sni)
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
            if host.contains([':', '[', ']']) {
                return None;
            }
            let host = coreblock_core::domain::normalize_host(&host);
            return (!host.is_empty()).then_some(host);
        }
    }
    None
}

/// CONNECT tüneli kurulduktan sonra istemcinin ilk TLS kaydını (ClientHello)
/// tamponlar. Böylece SNI, ilk baytlar sunucuya gitmeden denetlenebilir.
fn handshake(mut wire: &[u8]) -> io::Result<Option<Vec<u8>>> {
    let mut message = Vec::new();
    while wire.len() >= 5 {
        if wire[0] != 22 {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let end = 5 + u16::from_be_bytes([wire[3], wire[4]]) as usize;
        let Some(payload) = wire.get(5..end) else {
            break;
        };
        message.extend_from_slice(payload);
        if message.len() >= 4 {
            let len = u32::from_be_bytes([0, message[1], message[2], message[3]]) as usize;
            if message[0] != 1 {
                return Err(io::ErrorKind::InvalidData.into());
            }
            if message.len() >= 4 + len {
                return Ok(Some(message));
            }
        }
        wire = &wire[end..];
    }
    Ok(None)
}

pub fn capture_initial(
    stream: &mut TcpStream,
    prefetched: &[u8],
    max: usize,
) -> io::Result<Vec<u8>> {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    let mut buf = prefetched.to_vec();
    let mut chunk = [0u8; 4096];
    loop {
        if !buf.is_empty() && (buf[0] != 22 || handshake(&buf)?.is_some()) {
            return Ok(buf);
        }
        let room = max.saturating_sub(buf.len()).min(chunk.len());
        if room == 0 {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let left = deadline
            .checked_duration_since(std::time::Instant::now())
            .filter(|d| !d.is_zero())
            .ok_or(io::ErrorKind::TimedOut)?;
        stream.set_read_timeout(Some(left))?;
        let n = stream.read(&mut chunk[..room])?;
        if n == 0 {
            if buf.is_empty() {
                return Ok(buf);
            }
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        buf.extend_from_slice(&chunk[..n]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_non_tls() {
        assert_eq!(inspect(b"GET / HTTP/1.1\r\n").unwrap(), None);
        assert!(inspect(&[0x16, 0x03, 0x01, 0x00]).is_err());
    }
}

#[cfg(test)]
mod record_tests {
    use super::*;
    #[test]
    fn reads_sni_across_record_boundary() {
        let mut hello = vec![0; 34];
        hello.extend([
            0, 0, 2, 0x13, 1, 1, 0, 0, 12, 0, 0, 0, 8, 0, 6, 0, 0, 3, b'a', b'.', b'b',
        ]);
        let mut message = vec![1, 0, 0, hello.len() as u8];
        message.extend(hello);
        let mut wire = Vec::new();
        for part in message.chunks(11) {
            wire.extend([22, 3, 3, 0, part.len() as u8]);
            wire.extend(part);
        }
        assert_eq!(inspect(&wire).unwrap().as_deref(), Some("a.b"));
    }
}

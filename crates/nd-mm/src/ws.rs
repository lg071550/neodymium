use std::io::{Read, Write};
use std::net::TcpStream;

pub const MAX_FRAME: u64 = 16 * 1024 * 1024;
const MAX_HEAD: usize = 16 * 1024;

pub const READ_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

pub fn connect(base: &str, path: &str) -> std::io::Result<TcpStream> {
    let host = base.trim_start_matches("http://").trim_end_matches('/');
    let mut s = TcpStream::connect(host)?;
    s.set_nodelay(true)?;

    s.set_read_timeout(Some(READ_TIMEOUT))?;
    let req = format!(
        "GET {path} HTTP/1.1\r\nHost: {host}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: bmQtbW0tc3RyZWFtLWtleQ==\r\nSec-WebSocket-Version: 13\r\n\r\n"
    );
    s.write_all(req.as_bytes())?;
    let mut buf = [0u8; 1];
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        if head.len() >= MAX_HEAD {
            return Err(std::io::Error::other("websocket upgrade: response head too long"));
        }
        s.read_exact(&mut buf)?;
        head.push(buf[0]);
    }
    if !head.starts_with(b"HTTP/1.1 101") {
        return Err(std::io::Error::other("websocket upgrade refused"));
    }
    Ok(s)
}

pub fn read(s: &mut TcpStream) -> std::io::Result<Option<String>> {
    read_frame(s)
}

fn read_frame<S: Read + Write>(s: &mut S) -> std::io::Result<Option<String>> {
    let mut h = [0u8; 2];
    s.read_exact(&mut h)?;
    let op = h[0] & 0x0f;
    let mut len = (h[1] & 0x7f) as u64;
    if len == 126 {
        let mut b = [0u8; 2];
        s.read_exact(&mut b)?;
        len = u16::from_be_bytes(b) as u64;
    } else if len == 127 {
        let mut b = [0u8; 8];
        s.read_exact(&mut b)?;
        len = u64::from_be_bytes(b);
    }
    if len > MAX_FRAME {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("websocket frame of {len} bytes (limit {MAX_FRAME})"),
        ));
    }
    let len = usize::try_from(len).map_err(|_| std::io::Error::other("frame length"))?;
    let mut payload = vec![0u8; len];
    s.read_exact(&mut payload)?;
    match op {
        0x1 => Ok(Some(String::from_utf8_lossy(&payload).into_owned())),
        0x8 => Err(std::io::Error::other("closed")),
        0x9 if payload.len() < 126 => {
            let mut f = vec![0x8a, 0x80 | payload.len() as u8, 0, 0, 0, 0];
            f.extend_from_slice(&payload);
            s.write_all(&f)?;
            Ok(None)
        }
        _ => Ok(None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Pipe {
        input: std::io::Cursor<Vec<u8>>,
        output: Vec<u8>,
    }

    impl Read for Pipe {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            self.input.read(buf)
        }
    }

    impl Write for Pipe {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.output.write(buf)
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    fn pipe(bytes: Vec<u8>) -> Pipe {
        Pipe {
            input: std::io::Cursor::new(bytes),
            output: Vec::new(),
        }
    }

    #[test]
    fn an_oversized_length_is_refused_before_allocating() {
        let mut huge = vec![0x81, 127];
        huge.extend_from_slice(&u64::MAX.to_be_bytes());
        let e = read_frame(&mut pipe(huge)).unwrap_err();
        assert_eq!(e.kind(), std::io::ErrorKind::InvalidData);
        let mut text = vec![0x81, 5];
        text.extend_from_slice(b"hello");
        assert_eq!(read_frame(&mut pipe(text)).unwrap().as_deref(), Some("hello"));
        let mut p = pipe(vec![0x89, 2, b'h', b'i']);
        assert_eq!(read_frame(&mut p).unwrap(), None);
        assert_eq!(p.output, [0x8a, 0x82, 0, 0, 0, 0, b'h', b'i'], "pong echoes the ping");
    }
}

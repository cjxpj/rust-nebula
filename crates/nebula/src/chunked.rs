//! HTTP/1.1 chunked 请求体解码。
//!
//! 只负责分块正文本身：调用方已经读完头部，并把头部之后已经读到的字节作为
//! prefix 传入。解码是严格且增量的：每块先校验大小再读取，累计正文超过上限
//! 立即返回 TooLarge，不会按块头声明的大小预先分配大缓冲区。
//!
//! 为了抵抗请求走私，只接受每行以 CRLF 结尾的规范编码；块扩展被忽略，trailer
//! 有独立的行数与字节上限，超出视为 malformed。

use std::io::{self, Read};

/// 块大小行与 trailer 行的最大字节数。
const MAX_CHUNK_LINE: usize = 1024;
/// trailer 总字节上限。
const MAX_TRAILER_BYTES: usize = 8 * 1024;
/// trailer 行数上限。
const MAX_TRAILER_LINES: usize = 32;
/// 单次预分配的保守上限，避免块头声明值直接放大内存占用。
const READ_CHUNK: usize = 64 * 1024;

#[derive(Debug)]
pub enum ChunkError {
    Io(io::Error),
    TooLarge,
    Malformed,
}

impl From<io::Error> for ChunkError {
    fn from(value: io::Error) -> ChunkError {
        ChunkError::Io(value)
    }
}

struct Source<'a, R: Read> {
    prefix: &'a [u8],
    pos: usize,
    stream: &'a mut R,
}

impl<'a, R: Read> Source<'a, R> {
    fn read_byte(&mut self) -> io::Result<Option<u8>> {
        if self.pos < self.prefix.len() {
            let b = self.prefix[self.pos];
            self.pos += 1;
            return Ok(Some(b));
        }
        let mut one = [0u8; 1];
        match self.stream.read(&mut one)? {
            0 => Ok(None),
            _ => Ok(Some(one[0])),
        }
    }

    /// 读取一行，去掉行尾 CRLF；不接受裸 LF，也不接受超长行。
    fn read_line(&mut self, out: &mut Vec<u8>) -> Result<(), ChunkError> {
        out.clear();
        loop {
            if out.len() >= MAX_CHUNK_LINE {
                return Err(ChunkError::Malformed);
            }
            match self.read_byte()? {
                None => return Err(ChunkError::Malformed),
                Some(b'\n') => {
                    if out.last() == Some(&b'\r') {
                        out.pop();
                        return Ok(());
                    }
                    return Err(ChunkError::Malformed);
                }
                Some(b) => out.push(b),
            }
        }
    }

    /// 精确读取 n 字节正文；prefix 中已有的字节优先消费。
    fn read_body(&mut self, out: &mut Vec<u8>, mut n: usize) -> Result<(), ChunkError> {
        if self.pos < self.prefix.len() {
            let take = (self.prefix.len() - self.pos).min(n);
            out.extend_from_slice(&self.prefix[self.pos..self.pos + take]);
            self.pos += take;
            n -= take;
        }
        let mut buf = [0u8; READ_CHUNK];
        while n > 0 {
            let want = n.min(buf.len());
            let got = self.stream.read(&mut buf[..want])?;
            if got == 0 {
                return Err(ChunkError::Malformed);
            }
            out.extend_from_slice(&buf[..got]);
            n -= got;
        }
        Ok(())
    }
}

/// 解析块大小行；扩展在分号之后忽略。
fn parse_size(line: &[u8]) -> Result<usize, ChunkError> {
    let mut token = line.split(|b| *b == b';').next().unwrap_or(&[]);
    while matches!(token.first(), Some(&b' ') | Some(&b'\t')) {
        token = &token[1..];
    }
    while matches!(token.last(), Some(&b' ') | Some(&b'\t')) {
        token = &token[..token.len() - 1];
    }
    if token.is_empty() || token.len() > 16 || !token.iter().all(|b| b.is_ascii_hexdigit()) {
        return Err(ChunkError::Malformed);
    }
    let text = std::str::from_utf8(token).map_err(|_| ChunkError::Malformed)?;
    usize::from_str_radix(text, 16).map_err(|_| ChunkError::TooLarge)
}

fn read_trailers<R: Read>(src: &mut Source<'_, R>) -> Result<(), ChunkError> {
    let mut line = Vec::new();
    let mut total = 0usize;
    for _ in 0..=MAX_TRAILER_LINES {
        src.read_line(&mut line)?;
        if line.is_empty() {
            return Ok(());
        }
        total = total
            .checked_add(line.len() + 2)
            .ok_or(ChunkError::Malformed)?;
        if total > MAX_TRAILER_BYTES {
            return Err(ChunkError::Malformed);
        }
    }
    Err(ChunkError::Malformed)
}

/// 解码一个 chunked 正文。prefix 是头部之后已经读到的字节，stream 是剩余输入。
pub fn decode<R: Read>(prefix: &[u8], stream: &mut R, limit: usize) -> Result<Vec<u8>, ChunkError> {
    let mut src = Source {
        prefix,
        pos: 0,
        stream,
    };
    let mut body = Vec::new();
    let mut line = Vec::new();
    loop {
        src.read_line(&mut line)?;
        let size = parse_size(&line)?;
        if size == 0 {
            read_trailers(&mut src)?;
            return Ok(body);
        }
        let next_len = body.len().checked_add(size).ok_or(ChunkError::TooLarge)?;
        if next_len > limit {
            return Err(ChunkError::TooLarge);
        }
        body.reserve(size.min(READ_CHUNK));
        src.read_body(&mut body, size)?;
        src.read_line(&mut line)?;
        if !line.is_empty() {
            return Err(ChunkError::Malformed);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn decode_all(raw: &[u8], limit: usize) -> Result<Vec<u8>, ChunkError> {
        let mut cursor = Cursor::new(raw.to_vec());
        decode(&[], &mut cursor, limit)
    }

    #[test]
    fn decodes_multiple_chunks_and_extensions() {
        let raw = b"5;foo=bar\r\nhello\r\n1\r\n \r\n5\r\nworld\r\n0\r\n\r\n";
        assert_eq!(decode_all(raw, 1024).unwrap(), b"hello world");
    }

    #[test]
    fn skips_bounded_trailers() {
        let raw = b"4\r\nbody\r\n0\r\nX-Check: yes\r\nX-More: 1\r\n\r\n";
        assert_eq!(decode_all(raw, 1024).unwrap(), b"body");
    }

    #[test]
    fn prefix_bytes_are_consumed_before_the_stream() {
        let raw = b"3\r\nabc\r\n0\r\n\r\n";
        let split = 6;
        let mut cursor = Cursor::new(raw[split..].to_vec());
        let body = decode(&raw[..split], &mut cursor, 1024).unwrap();
        assert_eq!(body, b"abc");
    }

    struct OneByte<R>(R);

    impl<R: Read> Read for OneByte<R> {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            if buf.is_empty() {
                return Ok(0);
            }
            let mut one = [0u8; 1];
            let n = self.0.read(&mut one)?;
            if n == 0 {
                return Ok(0);
            }
            buf[0] = one[0];
            Ok(1)
        }
    }

    #[test]
    fn handles_fragmented_network_reads() {
        let raw = b"a\r\n0123456789\r\n0\r\n\r\n";
        let mut reader = OneByte(Cursor::new(raw.to_vec()));
        assert_eq!(decode(&[], &mut reader, 64).unwrap(), b"0123456789");
    }

    #[test]
    fn enforces_the_total_body_limit_before_allocating() {
        let raw = b"5\r\nhello\r\n0\r\n\r\n";
        assert!(matches!(decode_all(raw, 4), Err(ChunkError::TooLarge)));
    }

    #[test]
    fn rejects_malformed_framing() {
        let cases: &[&[u8]] = &[
            b"5\nhello\r\n0\r\n\r\n",
            b"z\r\nhello\r\n0\r\n\r\n",
            b"5\r\nhelloX0\r\n\r\n",
            b"5\r\nhel",
            b"0\r\nX: y\r\n",
            b"\r\n",
        ];
        for raw in cases {
            assert!(
                matches!(decode_all(raw, 1024), Err(ChunkError::Malformed)),
                "{:?}",
                String::from_utf8_lossy(raw)
            );
        }
    }

    #[test]
    fn rejects_huge_chunk_sizes_without_allocating() {
        let raw = b"ffffffffffffffff\r\n";
        assert!(matches!(decode_all(raw, 1024), Err(ChunkError::TooLarge)));
    }
}

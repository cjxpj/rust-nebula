//! HTTP/1.1 chunked 请求体解码。
//!
//! 只负责分块正文本身：调用方已经读完头部，并把头部之后已经读到的字节作为
//! prefix 传入。[ChunkedReader] 是增量 `Read` 适配器：每次只解码调用方要的字节
//! 数，累计正文超过上限立即返回 TooLarge，不会按块头声明的大小预先分配大缓冲区；
//! [decode] 是它在「整体缓冲」场景下的薄封装。
//!
//! 为了抵抗请求走私，只接受每行以 CRLF 结尾的规范编码；块扩展被忽略但可通过
//! [ChunkedReader::chunk_ext] 查看；trailer 有独立的行数与字节上限，超出视为
//! malformed；读到结束块与 trailer 终点后精确停在请求边界，不会多读一个字节。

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

/// 解码状态机。结构错误一旦发生就停在 `Failed`，之后的 `read` 持续报错而不是
/// 伪装成 EOF；纯 IO 错误不改变状态，交给调用方决定是否继续。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum State {
    Size,
    Body,
    Crlf,
    Trailer,
    Done,
    Failed,
}

/// chunked 正文的增量读取器。
///
/// 它消费 `prefix`（头部之后已经预读的字节）与 `stream` 的剩余输入，只把解码后的
/// 正文字节交给调用方；块大小行、块尾 CRLF 与 trailer 都在内部消化。读到结束块与
/// trailer 的空行后返回 EOF，并且**不会多读**下一个请求的字节，因此同一连接上的
/// 后续请求不会被吞掉。
pub struct ChunkedReader<R: Read> {
    prefix: Vec<u8>,
    pos: usize,
    stream: R,
    limit: usize,
    /// 已解码的正文字节数。
    total: usize,
    /// 最近一个块的声明大小；0 表示结束块。
    chunk_size: usize,
    /// 当前块尚未交付的字节数。
    chunk_left: usize,
    /// 最近一个块大小行中分号之后的扩展文本。
    chunk_ext: Option<String>,
    /// 已读取的 trailer 行（不含 CRLF）。
    trailers: Vec<String>,
    trailer_bytes: usize,
    state: State,
    failure: Option<ChunkError>,
}

impl<R: Read> ChunkedReader<R> {
    /// 用「头部之后已预读的字节」和剩余输入构造增量解码器。
    ///
    /// `limit` 是解码后正文的字节上限；块头声明的累计长度超过它时立即返回
    /// TooLarge，不会先分配再校验。
    pub fn new(prefix: &[u8], stream: R, limit: usize) -> ChunkedReader<R> {
        ChunkedReader {
            prefix: prefix.to_vec(),
            pos: 0,
            stream,
            limit,
            total: 0,
            chunk_size: 0,
            chunk_left: 0,
            chunk_ext: None,
            trailers: Vec::new(),
            trailer_bytes: 0,
            state: State::Size,
            failure: None,
        }
    }

    /// 结构错误（TooLarge/Malformed）；纯 IO 错误以 `io::Error` 原样返回，不在此记录。
    ///
    /// multipart 这类把 `io::Error` 包装成自家错误类型的调用方，可以用它还原
    /// 「超限」与「畸形」的区别，避免把 413 误报成 500。
    pub fn error(&self) -> Option<&ChunkError> {
        self.failure.as_ref()
    }

    /// 取走结构错误，便于 `decode` 之类的薄封装还原原始 `ChunkError`。
    pub fn take_error(&mut self) -> Option<ChunkError> {
        self.failure.take()
    }

    /// 丢弃剩余正文，读完结束块与 trailer；用于调用方提前停止解析后补齐 framing。
    ///
    /// 成功返回时 `is_done()` 为真，输入恰好停在请求边界。
    pub fn drain(&mut self) -> Result<(), ChunkError> {
        let mut scratch = [0u8; READ_CHUNK];
        loop {
            match self.read(&mut scratch) {
                Ok(0) => return Ok(()),
                Ok(_) => {}
                Err(err) => return Err(self.take_error().unwrap_or(ChunkError::Io(err))),
            }
        }
    }

    /// 读一行（去掉 CRLF）；不接受裸 LF、超长行或提前 EOF。
    fn read_line(&mut self) -> io::Result<Vec<u8>> {
        let mut line = Vec::new();
        loop {
            if line.len() >= MAX_CHUNK_LINE {
                return Err(self.mark_malformed());
            }
            let mut one = [0u8; 1];
            let got = self.read_raw(&mut one)?;
            if got == 0 {
                return Err(self.mark_malformed());
            }
            if one[0] == b'\n' {
                if line.last() == Some(&b'\r') {
                    line.pop();
                    return Ok(line);
                }
                return Err(self.mark_malformed());
            }
            line.push(one[0]);
        }
    }

    /// 精确读取最多 `out.len()` 字节；prefix 中的字节优先消费。
    fn read_raw(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if self.pos < self.prefix.len() {
            let take = (self.prefix.len() - self.pos).min(out.len());
            out[..take].copy_from_slice(&self.prefix[self.pos..self.pos + take]);
            self.pos += take;
            return Ok(take);
        }
        loop {
            match self.stream.read(out) {
                Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                other => return other,
            }
        }
    }

    /// 读块大小行并进入 `Body` 或 `Trailer`。
    fn begin_chunk(&mut self) -> io::Result<()> {
        let line = self.read_line()?;
        let size = match parse_size(&line) {
            Ok(size) => size,
            Err(err) => return Err(self.mark_failed(err)),
        };
        self.chunk_size = size;
        self.chunk_ext = parse_ext(&line);
        if size == 0 {
            self.trailer_bytes = 0;
            self.state = State::Trailer;
            return Ok(());
        }
        let next = match self.total.checked_add(size) {
            Some(next) => next,
            None => return Err(self.mark_too_large()),
        };
        if next > self.limit {
            return Err(self.mark_too_large());
        }
        self.chunk_left = size;
        self.state = State::Body;
        Ok(())
    }

    fn record_trailer(&mut self, line: Vec<u8>) -> io::Result<()> {
        self.trailer_bytes = match self.trailer_bytes.checked_add(line.len() + 2) {
            Some(total) => total,
            None => return Err(self.mark_malformed()),
        };
        if self.trailer_bytes > MAX_TRAILER_BYTES || self.trailers.len() >= MAX_TRAILER_LINES {
            return Err(self.mark_malformed());
        }
        self.trailers
            .push(String::from_utf8_lossy(&line).into_owned());
        Ok(())
    }

    fn mark_failed(&mut self, error: ChunkError) -> io::Error {
        let kind = match &error {
            ChunkError::TooLarge => io::ErrorKind::Other,
            ChunkError::Malformed | ChunkError::Io(_) => io::ErrorKind::InvalidData,
        };
        self.state = State::Failed;
        self.failure = Some(error);
        io::Error::new(kind, "chunked 正文解码失败")
    }

    fn mark_too_large(&mut self) -> io::Error {
        self.mark_failed(ChunkError::TooLarge)
    }

    fn mark_malformed(&mut self) -> io::Error {
        self.mark_failed(ChunkError::Malformed)
    }

    /// 失败状态下的重复读取：保持错误语义，不返回 EOF。
    fn previous_failure(&self) -> io::Error {
        let kind = match self.failure.as_ref() {
            Some(ChunkError::TooLarge) => io::ErrorKind::Other,
            _ => io::ErrorKind::InvalidData,
        };
        io::Error::new(kind, "chunked 正文此前已解码失败")
    }
}

/// 只读进度视图：生产路径只用 `read`/`drain`，这些访问器留给调用方做诊断与
/// 测试断言。模块本身是私有的，所以非测试构建里它们看起来没有被使用。
#[allow(dead_code)]
impl<R: Read> ChunkedReader<R> {
    /// 正文字节上限。
    pub fn limit(&self) -> usize {
        self.limit
    }

    /// 已解码的正文字节数。
    pub fn consumed(&self) -> usize {
        self.total
    }

    /// 距离上限还剩多少正文字节。
    pub fn remaining(&self) -> usize {
        self.limit - self.total
    }

    /// 最近一个块的大小；读到结束块后为 0。
    pub fn chunk_size(&self) -> usize {
        self.chunk_size
    }

    /// 最近一个块大小行里分号之后的扩展文本（已去掉首尾空白）。
    pub fn chunk_ext(&self) -> Option<&str> {
        self.chunk_ext.as_deref()
    }

    /// 已读取的 trailer 行，按出现顺序、不含 CRLF。
    pub fn trailers(&self) -> &[String] {
        &self.trailers
    }

    /// 是否已经读到结束块与 trailer 终点。
    pub fn is_done(&self) -> bool {
        self.state == State::Done
    }
}

impl<R: Read> Read for ChunkedReader<R> {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if out.is_empty() {
            return Ok(0);
        }
        loop {
            match self.state {
                State::Done => return Ok(0),
                State::Failed => return Err(self.previous_failure()),
                State::Size => self.begin_chunk()?,
                State::Body => {
                    let want = self.chunk_left.min(out.len());
                    let got = self.read_raw(&mut out[..want])?;
                    if got == 0 {
                        return Err(self.mark_malformed());
                    }
                    self.chunk_left -= got;
                    self.total += got;
                    if self.chunk_left == 0 {
                        self.state = State::Crlf;
                    }
                    return Ok(got);
                }
                State::Crlf => {
                    let line = self.read_line()?;
                    if !line.is_empty() {
                        return Err(self.mark_malformed());
                    }
                    self.state = State::Size;
                }
                State::Trailer => {
                    let line = self.read_line()?;
                    if line.is_empty() {
                        self.state = State::Done;
                        return Ok(0);
                    }
                    self.record_trailer(line)?;
                }
            }
        }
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

/// 取块大小行分号之后的扩展文本；空扩展视为没有。
fn parse_ext(line: &[u8]) -> Option<String> {
    let idx = line.iter().position(|b| *b == b';')?;
    let text = String::from_utf8_lossy(&line[idx + 1..]).trim().to_string();
    if text.is_empty() {
        None
    } else {
        Some(text)
    }
}

/// 解码一个 chunked 正文。prefix 是头部之后已经读到的字节，stream 是剩余输入。
pub fn decode<R: Read>(prefix: &[u8], stream: &mut R, limit: usize) -> Result<Vec<u8>, ChunkError> {
    let mut reader = ChunkedReader::new(prefix, stream, limit);
    let mut body = Vec::new();
    let mut buf = [0u8; READ_CHUNK];
    loop {
        match reader.read(&mut buf) {
            Ok(0) => return Ok(body),
            Ok(n) => body.extend_from_slice(&buf[..n]),
            Err(err) => return Err(reader.take_error().unwrap_or(ChunkError::Io(err))),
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

    #[test]
    fn reader_exposes_progress_and_stops_at_request_boundary() {
        let tail = b"GET /next HTTP/1.1\r\nHost: x\r\n\r\n";
        let mut raw = b"5;ext=md\r\nhello\r\n3\r\nabc\r\n0\r\nX-T: 1\r\n\r\n".to_vec();
        let chunked_len = raw.len();
        raw.extend_from_slice(tail);

        let mut cursor = Cursor::new(raw);
        let mut reader = ChunkedReader::new(&[], &mut cursor, 64);
        let mut body = Vec::new();
        reader.read_to_end(&mut body).unwrap();

        assert_eq!(body, b"helloabc");
        assert_eq!(reader.limit(), 64);
        assert_eq!(reader.consumed(), 8);
        assert_eq!(reader.remaining(), 56);
        assert_eq!(reader.chunk_size(), 0);
        assert_eq!(reader.chunk_ext(), None);
        assert_eq!(reader.trailers(), &["X-T: 1".to_string()]);
        assert!(reader.is_done());
        // 解码器恰好停在 chunked 正文末尾：后面的请求原样留在输入里。
        assert_eq!(cursor.position() as usize, chunked_len);
        let mut rest = Vec::new();
        cursor.read_to_end(&mut rest).unwrap();
        assert_eq!(rest, tail);
    }

    #[test]
    fn reader_exposes_chunk_metadata_and_drain_finishes_framing() {
        let raw = b"5;a=1\r\nhello\r\n3\r\nabc\r\n0\r\n\r\n";
        let mut cursor = Cursor::new(raw.to_vec());
        let mut reader = ChunkedReader::new(&[], &mut cursor, 16);
        let mut buf = [0u8; 5];
        assert_eq!(reader.read(&mut buf).unwrap(), 5);
        assert_eq!(&buf, b"hello");
        assert_eq!(reader.chunk_size(), 5);
        assert_eq!(reader.chunk_ext(), Some("a=1"));
        assert_eq!(reader.consumed(), 5);
        assert_eq!(reader.remaining(), 11);
        assert!(!reader.is_done());

        reader.drain().unwrap();
        assert!(reader.is_done());
        assert_eq!(reader.consumed(), 8);
        assert_eq!(reader.chunk_size(), 0);
        assert_eq!(reader.chunk_ext(), None);
        // drain 之后输入正好停在请求边界。
        assert_eq!(cursor.position() as usize, raw.len());
    }

    #[test]
    fn reader_keeps_structured_failure_for_callers() {
        let raw = b"5\r\nhello\r\n0\r\n\r\n";
        let mut cursor = Cursor::new(raw.to_vec());
        let mut reader = ChunkedReader::new(&[], &mut cursor, 4);
        let mut buf = [0u8; 8];
        let err = reader.read(&mut buf).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::Other);
        assert!(matches!(reader.error(), Some(ChunkError::TooLarge)));
        // 失败后重复读仍然是错误，不会被调用方误认为正常的正文结束。
        assert!(reader.read(&mut buf).is_err());
        assert!(matches!(reader.take_error(), Some(ChunkError::TooLarge)));
        assert!(reader.error().is_none());
        assert!(reader.read(&mut buf).is_err());

        let raw = b"z\r\nx\r\n0\r\n\r\n";
        let mut cursor = Cursor::new(raw.to_vec());
        let mut reader = ChunkedReader::new(&[], &mut cursor, 4);
        assert!(reader.read(&mut buf).is_err());
        assert!(matches!(reader.error(), Some(ChunkError::Malformed)));
    }

    #[test]
    fn reader_enforces_trailer_limits() {
        let mut raw = Vec::new();
        raw.extend_from_slice(b"0\r\n");
        for i in 0..33 {
            raw.extend_from_slice(format!("X-{i}: v\r\n").as_bytes());
        }
        raw.extend_from_slice(b"\r\n");
        let mut cursor = Cursor::new(raw);
        let mut reader = ChunkedReader::new(&[], &mut cursor, 8);
        let mut sink = Vec::new();
        assert!(reader.read_to_end(&mut sink).is_err());
        assert!(matches!(reader.error(), Some(ChunkError::Malformed)));

        // 行数不超限、但 trailer 总字节超过 8KiB。
        let mut raw = Vec::new();
        raw.extend_from_slice(b"0\r\n");
        for i in 0..30 {
            raw.extend_from_slice(format!("X-Pad-{i}: {}\r\n", "y".repeat(280)).as_bytes());
        }
        raw.extend_from_slice(b"\r\n");
        let mut cursor = Cursor::new(raw);
        let mut reader = ChunkedReader::new(&[], &mut cursor, 8);
        let mut sink = Vec::new();
        assert!(reader.read_to_end(&mut sink).is_err());
        assert!(matches!(reader.error(), Some(ChunkError::Malformed)));

        // 上限之内的 trailer 正常读完。
        let mut cursor = Cursor::new(b"0\r\nX-A: 1\r\nX-B: 2\r\n\r\n".to_vec());
        let mut reader = ChunkedReader::new(&[], &mut cursor, 8);
        let mut sink = Vec::new();
        reader.read_to_end(&mut sink).unwrap();
        assert!(reader.is_done());
        assert_eq!(reader.trailers().len(), 2);
    }
}

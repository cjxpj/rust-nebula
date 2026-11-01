//! WebSocket over TLS：把 tokio-rustls 连接拆成读写两半，适配成同步 Read/Write。
//!
//! TLS 连接本身不可克隆，因此用 `tokio::io::split` 得到两个半连接，各由一个
//! 异步任务驱动：
//! - 读任务把解密后的字节放进有界队列，同步读端阻塞取用；
//! - 写任务逐块写入并回 ack，同步写端在 ack 后才返回，保持原有 flush 语义。
//!
//! 强制断开沿用 `WsWriter` 的关闭钩子：直接 shutdown 底层 TCP 句柄，
//! 让两个异步任务和阻塞中的读端同时退出。

use std::io::{self, Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc as std_mpsc;
use std::sync::Arc;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::mpsc;

/// 单次从 TLS 读取的字节数。
const READ_CHUNK: usize = 16 * 1024;
/// 读队列块数：限制预读量，避免慢处理函数把内存吃满。
const READ_QUEUE: usize = 8;
/// 写命令队列长度：同步写端每块都要等 ack，队列只用来吸收少量并发。
const WRITE_QUEUE: usize = 8;

/// 强制断开底层连接的钩子。
pub(super) type ShutdownHook = Arc<dyn Fn() + Send + Sync>;

enum WssCmd {
    Write(Vec<u8>, std_mpsc::Sender<io::Result<()>>),
    Flush(std_mpsc::Sender<io::Result<()>>),
}

/// TLS 连接的同步读端。
pub(super) struct TlsReader {
    rx: mpsc::Receiver<io::Result<Vec<u8>>>,
    buf: Vec<u8>,
    pos: usize,
    cancel: Arc<AtomicBool>,
}

impl Read for TlsReader {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if out.is_empty() {
            return Ok(0);
        }
        loop {
            if self.pos < self.buf.len() {
                let n = out.len().min(self.buf.len() - self.pos);
                out[..n].copy_from_slice(&self.buf[self.pos..self.pos + n]);
                self.pos += n;
                return Ok(n);
            }
            if self.cancel.load(Ordering::SeqCst) {
                return Ok(0);
            }
            match self.rx.blocking_recv() {
                Some(Ok(data)) => {
                    if data.is_empty() {
                        return Ok(0);
                    }
                    self.buf = data;
                    self.pos = 0;
                }
                Some(Err(e)) => return Err(e),
                None => return Ok(0),
            }
        }
    }
}

/// TLS 连接的同步写端：每块写完并 flush 后才返回。
#[derive(Clone)]
pub(super) struct TlsWriter {
    tx: mpsc::Sender<WssCmd>,
}

impl Write for TlsWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        let (ack_tx, ack_rx) = std_mpsc::channel();
        self.tx
            .blocking_send(WssCmd::Write(buf.to_vec(), ack_tx))
            .map_err(|_| broken_pipe())?;
        match ack_rx.recv() {
            Ok(Ok(())) => Ok(buf.len()),
            Ok(Err(e)) => Err(e),
            Err(_) => Err(broken_pipe()),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        let (ack_tx, ack_rx) = std_mpsc::channel();
        self.tx
            .blocking_send(WssCmd::Flush(ack_tx))
            .map_err(|_| broken_pipe())?;
        match ack_rx.recv() {
            Ok(result) => result,
            Err(_) => Err(broken_pipe()),
        }
    }
}

fn broken_pipe() -> io::Error {
    io::Error::new(io::ErrorKind::BrokenPipe, "TLS 连接已关闭")
}

/// 把已完成握手的 TLS 连接拆成同步读写端与关闭钩子。
pub(super) fn split(
    tls: tokio_rustls::server::TlsStream<tokio::net::TcpStream>,
    raw: std::net::TcpStream,
    cancel: Arc<AtomicBool>,
) -> (TlsReader, TlsWriter, ShutdownHook) {
    let (mut read_half, mut write_half) = tokio::io::split(tls);
    let (read_tx, read_rx) = mpsc::channel::<io::Result<Vec<u8>>>(READ_QUEUE);
    let (write_tx, mut write_rx) = mpsc::channel::<WssCmd>(WRITE_QUEUE);

    super::h2serve::runtime().spawn(async move {
        loop {
            let mut buf = vec![0u8; READ_CHUNK];
            match read_half.read(&mut buf).await {
                Ok(0) => {
                    let _ = read_tx.send(Ok(Vec::new())).await;
                    break;
                }
                Ok(n) => {
                    buf.truncate(n);
                    if read_tx.send(Ok(buf)).await.is_err() {
                        break;
                    }
                }
                Err(e) => {
                    let _ = read_tx.send(Err(e)).await;
                    break;
                }
            }
        }
    });

    super::h2serve::runtime().spawn(async move {
        while let Some(cmd) = write_rx.recv().await {
            let failed = match cmd {
                WssCmd::Write(data, ack) => {
                    let result = write_half.write_all(&data).await;
                    let failed = result.is_err();
                    let _ = ack.send(result);
                    failed
                }
                WssCmd::Flush(ack) => {
                    let result = write_half.flush().await;
                    let failed = result.is_err();
                    let _ = ack.send(result);
                    failed
                }
            };
            if failed {
                break;
            }
        }
        let _ = write_half.shutdown().await;
    });

    let shutdown: ShutdownHook = Arc::new(move || {
        let _ = raw.shutdown(std::net::Shutdown::Both);
    });

    (
        TlsReader {
            rx: read_rx,
            buf: Vec::new(),
            pos: 0,
            cancel,
        },
        TlsWriter { tx: write_tx },
        shutdown,
    )
}

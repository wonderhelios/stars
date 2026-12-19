//! Minimal, dependency-light async RFC 6455 WebSocket client over `tokio-rustls`.
//! Supports direct TLS, HTTP `CONNECT` proxies, and `SOCKS5` / `SOCKS5h` remote-DNS proxies,
//! with automatic masked `Pong` replies to Binance server `Ping` frames.

use anyhow::{bail, Context, Result};
use base64::{engine::general_purpose::STANDARD as B64, Engine as _};
use rustls::pki_types::ServerName;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context as TaskContext, Poll};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadBuf};
use tokio::net::TcpStream;
use tokio_rustls::{client::TlsStream, TlsConnector};

const MAX_WS_PAYLOAD_BYTES: usize = 16 * 1024 * 1024;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(12);

pub(super) trait AsyncRw: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> AsyncRw for T {}

/// Stream wrapper allowing leftover bytes read during the HTTP `101` upgrade header scan
/// to be consumed seamlessly by subsequent WebSocket frame reads.
pub(super) struct PrefixedStream<S> {
    prefix: Vec<u8>,
    pos: usize,
    inner: S,
}

impl<S> PrefixedStream<S> {
    pub fn new(prefix: Vec<u8>, inner: S) -> Self {
        Self { prefix, pos: 0, inner }
    }
}

impl<S: AsyncRead + Unpin> AsyncRead for PrefixedStream<S> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut TaskContext<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        if self.pos < self.prefix.len() {
            let rem = &self.prefix[self.pos..];
            let n = rem.len().min(buf.remaining());
            buf.put_slice(&rem[..n]);
            self.pos += n;
            if self.pos >= self.prefix.len() {
                self.prefix.clear();
                self.pos = 0;
            }
            return Poll::Ready(Ok(()));
        }
        Pin::new(&mut self.inner).poll_read(cx, buf)
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for PrefixedStream<S> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut TaskContext<'_>,
        data: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        Pin::new(&mut self.inner).poll_write(cx, data)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut TaskContext<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.inner).poll_flush(cx)
    }

    fn poll_shutdown(
        mut self: Pin<&mut Self>,
        cx: &mut TaskContext<'_>,
    ) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}

pub(super) struct WsStream {
    io: PrefixedStream<TlsStream<Box<dyn AsyncRw>>>,
    frag_opcode: Option<u8>,
    frag_buf: Vec<u8>,
    mask_seed: u64,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum WsEvent {
    Text(String),
    Closed,
}

fn parse_wss_url(url: &str) -> Result<(String, u16, String)> {
    let rest = url
        .strip_prefix("wss://")
        .context("WebSocket URL 必须以 wss:// 开头")?;
    let (host_port, path) = match rest.find('/') {
        Some(idx) => (&rest[..idx], &rest[idx..]),
        None => (rest, "/"),
    };
    let (host, port) = match host_port.rsplit_once(':') {
        Some((h, p)) => (h.to_string(), p.parse::<u16>().context("无效端口")?),
        None => (host_port.to_string(), 443),
    };
    if host.is_empty() {
        bail!("WebSocket host 为空");
    }
    Ok((host, port, path.to_string()))
}

enum ProxySpec {
    Http { host: String, port: u16 },
    Socks5 { host: String, port: u16 },
}

fn parse_proxy_spec(raw: &str) -> Result<Option<ProxySpec>> {
    let s = raw.trim();
    if s.is_empty() {
        return Ok(None);
    }
    let (scheme, rest) = s.split_once("://").unwrap_or(("http", s));
    let host_port = rest
        .rsplit_once('@')
        .map(|(_, hp)| hp)
        .unwrap_or(rest)
        .trim_end_matches('/');
    let (host, port_str) = host_port
        .rsplit_once(':')
        .context("代理地址缺少端口号")?;
    let port = port_str.parse::<u16>().context("代理端口无效")?;
    match scheme.to_ascii_lowercase().as_str() {
        "http" | "https" => Ok(Some(ProxySpec::Http {
            host: host.to_string(),
            port,
        })),
        "socks5" | "socks5h" => Ok(Some(ProxySpec::Socks5 {
            host: host.to_string(),
            port,
        })),
        other => bail!("不支持的代理协议: {other}"),
    }
}

async fn open_tcp_or_proxy(host: &str, port: u16, proxy_url: &str) -> Result<Box<dyn AsyncRw>> {
    match parse_proxy_spec(proxy_url)? {
        None => {
            let tcp = tokio::time::timeout(CONNECT_TIMEOUT, TcpStream::connect((host, port)))
                .await
                .context("直连 TCP 超时")?
                .with_context(|| format!("直连 {host}:{port} 失败"))?;
            let _ = tcp.set_nodelay(true);
            Ok(Box::new(tcp))
        }
        Some(ProxySpec::Http {
            host: ph,
            port: pp,
        }) => {
            let mut tcp = tokio::time::timeout(CONNECT_TIMEOUT, TcpStream::connect((ph.as_str(), pp)))
                .await
                .context("连接 HTTP 代理超时")?
                .with_context(|| format!("连接 HTTP 代理 {ph}:{pp} 失败"))?;
            let _ = tcp.set_nodelay(true);
            let req = format!(
                "CONNECT {host}:{port} HTTP/1.1\r\nHost: {host}:{port}\r\nProxy-Connection: Keep-Alive\r\n\r\n"
            );
            tcp.write_all(req.as_bytes()).await?;
            let (hdr, extra) = read_http_headers(&mut tcp).await?;
            let status_line = hdr.lines().next().unwrap_or("");
            if !status_line.contains(" 200 ") {
                bail!("HTTP CONNECT 代理握手失败: {status_line}");
            }
            Ok(Box::new(PrefixedStream::new(extra, tcp)))
        }
        Some(ProxySpec::Socks5 {
            host: ph,
            port: pp,
        }) => {
            let mut tcp = tokio::time::timeout(CONNECT_TIMEOUT, TcpStream::connect((ph.as_str(), pp)))
                .await
                .context("连接 SOCKS5 代理超时")?
                .with_context(|| format!("连接 SOCKS5 代理 {ph}:{pp} 失败"))?;
            let _ = tcp.set_nodelay(true);
            tcp.write_all(&[0x05, 0x01, 0x00]).await?;
            let mut greet = [0u8; 2];
            tcp.read_exact(&mut greet).await?;
            if greet != [0x05, 0x00] {
                bail!("SOCKS5 免密协商失败: {greet:?}");
            }
            let hb = host.as_bytes();
            if hb.len() > 255 {
                bail!("目标域名过长");
            }
            let mut cmd = Vec::with_capacity(7 + hb.len());
            cmd.extend_from_slice(&[0x05, 0x01, 0x00, 0x03, hb.len() as u8]);
            cmd.extend_from_slice(hb);
            cmd.extend_from_slice(&port.to_be_bytes());
            tcp.write_all(&cmd).await?;

            let mut head = [0u8; 4];
            tcp.read_exact(&mut head).await?;
            if head[1] != 0x00 {
                bail!("SOCKS5 CONNECT 失败: code={}", head[1]);
            }
            let skip = match head[3] {
                0x01 => 4 + 2,
                0x04 => 16 + 2,
                0x03 => {
                    let mut l = [0u8; 1];
                    tcp.read_exact(&mut l).await?;
                    (l[0] as usize) + 2
                }
                other => bail!("未知 SOCKS5 ATYP: {other}"),
            };
            let mut rest = vec![0u8; skip];
            tcp.read_exact(&mut rest).await?;
            Ok(Box::new(tcp))
        }
    }
}

async fn read_http_headers<R: AsyncRead + Unpin>(reader: &mut R) -> Result<(String, Vec<u8>)> {
    let mut buf = Vec::with_capacity(512);
    let mut chunk = [0u8; 1024];
    loop {
        if buf.len() > 32 * 1024 {
            bail!("HTTP 响应头超长");
        }
        let n = tokio::time::timeout(CONNECT_TIMEOUT, reader.read(&mut chunk))
            .await
            .context("读取 HTTP 握手响应超时")??;
        if n == 0 {
            bail!("握手期间对端关闭连接");
        }
        buf.extend_from_slice(&chunk[..n]);
        if let Some(idx) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            let hdr_bytes = &buf[..idx];
            let hdr = String::from_utf8_lossy(hdr_bytes).into_owned();
            let extra = buf[idx + 4..].to_vec();
            return Ok((hdr, extra));
        }
    }
}

fn build_tls_connector() -> TlsConnector {
    let mut roots = rustls::RootCertStore::empty();
    roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let mut cfg = rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .expect("default TLS protocol versions")
        .with_root_certificates(roots)
        .with_no_client_auth();
    // Critical: WebSocket upgrade requires HTTP/1.1, never ALPN h2.
    cfg.alpn_protocols = vec![b"http/1.1".to_vec()];
    TlsConnector::from(Arc::new(cfg))
}

fn next_prng_u64(state: &mut u64) -> u64 {
    let mut x = *state;
    if x == 0 {
        x = 0x9e37_79b9_7f4a_7c15;
    }
    x ^= x << 13;
    x ^= x >> 7;
    x ^= x << 17;
    *state = x;
    x
}

/// Encode a client-to-server masked WebSocket control/data frame (RFC 6455 §5.3).
pub(super) fn encode_client_masked_frame(opcode: u8, payload: &[u8], mask_key: [u8; 4]) -> Vec<u8> {
    let len = payload.len();
    let mut out = Vec::with_capacity(14 + len);
    out.push(0x80 | (opcode & 0x0f));
    if len < 126 {
        out.push(0x80 | (len as u8));
    } else if len <= u16::MAX as usize {
        out.push(0x80 | 126);
        out.extend_from_slice(&(len as u16).to_be_bytes());
    } else {
        out.push(0x80 | 127);
        out.extend_from_slice(&(len as u64).to_be_bytes());
    }
    out.extend_from_slice(&mask_key);
    for (i, &b) in payload.iter().enumerate() {
        out.push(b ^ mask_key[i & 3]);
    }
    out
}

/// Read a single raw RFC 6455 frame `(fin, opcode, payload)` from any `AsyncRead`.
pub(super) async fn read_raw_ws_frame<R: AsyncRead + Unpin>(reader: &mut R) -> Result<(bool, u8, Vec<u8>)> {
    let mut h2 = [0u8; 2];
    reader.read_exact(&mut h2).await?;
    let fin = (h2[0] & 0x80) != 0;
    let opcode = h2[0] & 0x0f;
    let masked = (h2[1] & 0x80) != 0;
    let len_code = (h2[1] & 0x7f) as usize;

    let len = if len_code < 126 {
        len_code
    } else if len_code == 126 {
        let mut b = [0u8; 2];
        reader.read_exact(&mut b).await?;
        u16::from_be_bytes(b) as usize
    } else {
        let mut b = [0u8; 8];
        reader.read_exact(&mut b).await?;
        let v = u64::from_be_bytes(b);
        if v > MAX_WS_PAYLOAD_BYTES as u64 {
            bail!("WebSocket 帧超长: {v} bytes");
        }
        v as usize
    };

    if len > MAX_WS_PAYLOAD_BYTES {
        bail!("WebSocket 帧超过上限: {len} bytes");
    }

    let mut mask_key = [0u8; 4];
    if masked {
        reader.read_exact(&mut mask_key).await?;
    }

    let mut payload = vec![0u8; len];
    if len > 0 {
        reader.read_exact(&mut payload).await?;
        if masked {
            for (i, b) in payload.iter_mut().enumerate() {
                *b ^= mask_key[i & 3];
            }
        }
    }
    Ok((fin, opcode, payload))
}

impl WsStream {
    pub async fn connect(url: &str, proxy_url: &str) -> Result<Self> {
        let (host, port, path) = parse_wss_url(url)?;
        let transport = open_tcp_or_proxy(&host, port, proxy_url).await?;
        let server_name = ServerName::try_from(host.clone())
            .map_err(|_| anyhow::anyhow!("无效 TLS 域名: {host}"))?;
        let connector = build_tls_connector();
        let mut tls = tokio::time::timeout(CONNECT_TIMEOUT, connector.connect(server_name, transport))
            .await
            .context("TLS 握手超时")?
            .context("TLS 握手失败")?;

        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0x1234_5678_9abc_def0);
        let mut seed = nanos ^ ((std::process::id() as u64) << 32);
        let mut key_bytes = [0u8; 16];
        key_bytes[..8].copy_from_slice(&next_prng_u64(&mut seed).to_le_bytes());
        key_bytes[8..].copy_from_slice(&next_prng_u64(&mut seed).to_le_bytes());
        let ws_key = B64.encode(key_bytes);

        let host_hdr = if port == 443 {
            host.clone()
        } else {
            format!("{host}:{port}")
        };
        let req = format!(
            "GET {path} HTTP/1.1\r\n\
             Host: {host_hdr}\r\n\
             Upgrade: websocket\r\n\
             Connection: Upgrade\r\n\
             User-Agent: stars-collector-rust/1.0\r\n\
             Sec-WebSocket-Key: {ws_key}\r\n\
             Sec-WebSocket-Version: 13\r\n\r\n"
        );
        tls.write_all(req.as_bytes()).await?;
        tls.flush().await?;

        let (hdr, leftover) = read_http_headers(&mut tls).await?;
        let first_line = hdr.lines().next().unwrap_or("");
        if !first_line.starts_with("HTTP/1.1 101") {
            bail!("WebSocket Upgrade 失败: {first_line}");
        }

        Ok(Self {
            io: PrefixedStream::new(leftover, tls),
            frag_opcode: None,
            frag_buf: Vec::new(),
            mask_seed: seed,
        })
    }

    fn next_mask(&mut self) -> [u8; 4] {
        (next_prng_u64(&mut self.mask_seed) as u32).to_le_bytes()
    }

    pub async fn next_event(&mut self) -> Result<WsEvent> {
        loop {
            let (fin, opcode, payload) = read_raw_ws_frame(&mut self.io).await?;
            match opcode {
                // Continuation frame
                0x0 => {
                    if self.frag_opcode.is_none() {
                        bail!("收到孤立 WebSocket continuation 帧");
                    }
                    if self.frag_buf.len() + payload.len() > MAX_WS_PAYLOAD_BYTES {
                        bail!("WebSocket 分片消息超长");
                    }
                    self.frag_buf.extend_from_slice(&payload);
                    if fin {
                        let op = self.frag_opcode.take().unwrap_or(0x1);
                        let full = std::mem::take(&mut self.frag_buf);
                        if op == 0x1 {
                            return Ok(WsEvent::Text(String::from_utf8(full).context("WS UTF-8 解码失败")?));
                        }
                    }
                }
                // Text or Binary
                0x1 | 0x2 => {
                    if fin {
                        if opcode == 0x1 {
                            return Ok(WsEvent::Text(String::from_utf8(payload).context("WS UTF-8 解码失败")?));
                        }
                    } else {
                        self.frag_opcode = Some(opcode);
                        self.frag_buf.clear();
                        self.frag_buf.extend_from_slice(&payload);
                    }
                }
                // Close
                0x8 => {
                    let mask = self.next_mask();
                    let close_reply = encode_client_masked_frame(0x8, &[], mask);
                    let _ = self.io.write_all(&close_reply).await;
                    let _ = self.io.flush().await;
                    return Ok(WsEvent::Closed);
                }
                // Ping -> immediately reply with masked Pong echoing payload
                0x9 => {
                    let mask = self.next_mask();
                    let pong = encode_client_masked_frame(0xA, &payload, mask);
                    self.io.write_all(&pong).await?;
                    self.io.flush().await?;
                }
                // Pong -> ignore
                0xA => {}
                _ => {}
            }
        }
    }
}

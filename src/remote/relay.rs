//! Outbound WebSocket uplink to a Kumu Relay (Cloudflare Workers + Durable Objects).
//!
//! Connects the local remote bridge (`127.0.0.1:<port>`) to a public relay room
//! identified by `device_id`, multiplexing mobile WebSocket sessions and
//! `/artifacts/...` HTTP fetches over a single outbound TLS WebSocket.

use std::collections::{HashMap, VecDeque};
use std::io::{ErrorKind, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tungstenite::client::IntoClientRequest;
use tungstenite::http::HeaderValue;
use tungstenite::stream::MaybeTlsStream;
use tungstenite::{Error as WsError, Message, WebSocket};

/// Built-in default Kumu Relay URL used when the user has not configured a custom one.
pub const DEFAULT_RELAY_URL: &str = "https://kumu.yankewei.site";

const CONNECT_TIMEOUT: Duration = Duration::from_secs(8);
const PING_INTERVAL: Duration = Duration::from_secs(25);
const PONG_TIMEOUT: Duration = Duration::from_secs(65);
const LOOP_SLEEP: Duration = Duration::from_millis(5);
/// Keep raw HTTP proxy responses well below the relay's WebSocket frame ceiling
/// after Base64 (+33%) and JSON envelope overhead.
const MAX_HTTP_RESPONSE_BYTES: usize = 2_100_000;
const MAX_CONCURRENT_HTTP: usize = 16;
const MAX_PENDING_OUTBOUND: usize = 512;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RelayState {
    Connecting,
    Connected { public_url: String },
    Error(String),
    Stopped,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RelayConfig {
    pub relay_url: String,
    pub device_id: String,
    pub host_secret: String,
    pub public_token: String,
    pub access_key: Option<String>,
    pub local_port: u16,
}

impl RelayConfig {
    pub fn public_endpoint_url(&self) -> String {
        format!(
            "{}/d/{}",
            self.relay_url.trim_end_matches('/'),
            self.device_id
        )
    }

    fn is_https(&self) -> bool {
        self.relay_url.starts_with("https://")
    }

    fn host_ws_url(&self) -> String {
        let ws_base = if let Some(rest) = self.relay_url.strip_prefix("https://") {
            format!("wss://{rest}")
        } else if let Some(rest) = self.relay_url.strip_prefix("http://") {
            format!("ws://{rest}")
        } else {
            self.relay_url.clone()
        };
        format!("{}/host/{}", ws_base.trim_end_matches('/'), self.device_id)
    }
}

/// Normalize a user-supplied relay base URL into `https://<host>[:port][/path]`
/// (or `http://...` if explicitly specified), without a trailing slash.
pub fn normalize_relay_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.contains(|c: char| c.is_whitespace() || c.is_control() || c == '?' || c == '#')
    {
        return None;
    }
    let with_scheme = if let Some(rest) = trimmed.strip_prefix("wss://") {
        format!("https://{rest}")
    } else if let Some(rest) = trimmed.strip_prefix("ws://") {
        format!("http://{rest}")
    } else if trimmed.starts_with("https://") || trimmed.starts_with("http://") {
        trimmed.to_owned()
    } else {
        format!("https://{trimmed}")
    };
    let normalized = with_scheme.trim_end_matches('/').to_owned();
    let after_scheme = normalized
        .strip_prefix("https://")
        .or_else(|| normalized.strip_prefix("http://"))?;
    let authority = after_scheme.split('/').next().unwrap_or("");
    if authority.is_empty() || authority.contains('@') {
        return None;
    }
    Some(normalized)
}

/// Live handle to the background relay uplink thread.
pub struct RelayHandle {
    config: RelayConfig,
    stop: Arc<AtomicBool>,
    state: Arc<Mutex<RelayState>>,
}

impl RelayHandle {
    pub fn start(config: RelayConfig) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let state = Arc::new(Mutex::new(RelayState::Connecting));

        let thread_cfg = config.clone();
        let thread_stop = Arc::clone(&stop);
        let thread_state = Arc::clone(&state);

        let _ = thread::Builder::new()
            .name("kumu-relay-uplink".into())
            .spawn(move || run_relay_loop(thread_cfg, thread_stop, thread_state));

        Self {
            config,
            stop,
            state,
        }
    }

    pub fn config(&self) -> &RelayConfig {
        &self.config
    }

    pub fn public_url(&self) -> String {
        self.config.public_endpoint_url()
    }

    pub fn state(&self) -> RelayState {
        self.state
            .lock()
            .map(|g| g.clone())
            .unwrap_or(RelayState::Stopped)
    }

    pub fn stop(mut self) {
        self.stop_inner();
    }

    fn stop_inner(&mut self) {
        // Signal the background thread to exit without blocking the GPUI main
        // thread on an in-flight DNS/TCP/TLS connect.
        self.stop.store(true, Ordering::SeqCst);
        if let Ok(mut guard) = self.state.lock() {
            *guard = RelayState::Stopped;
        }
    }
}

impl Drop for RelayHandle {
    fn drop(&mut self) {
        self.stop_inner();
    }
}

#[derive(Deserialize)]
#[serde(tag = "t")]
enum RelayToHostMsg {
    #[serde(rename = "open")]
    Open { c: String },
    #[serde(rename = "close")]
    Close { c: String },
    #[serde(rename = "txt")]
    Txt { c: String, d: String },
    #[serde(rename = "bin")]
    Bin { c: String, d: String },
    #[serde(rename = "http_req")]
    HttpReq {
        id: String,
        method: String,
        path: String,
        #[serde(default)]
        cookie: String,
        #[serde(default)]
        auth: String,
    },
    #[serde(rename = "pong")]
    Pong,
}

#[derive(Serialize)]
#[serde(tag = "t")]
enum HostToRelayMsg {
    #[serde(rename = "txt")]
    Txt { c: String, d: String },
    #[serde(rename = "bin")]
    Bin { c: String, d: String },
    #[serde(rename = "close")]
    Close {
        c: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },
    #[serde(rename = "http_resp")]
    HttpResp {
        id: String,
        status: u16,
        headers: Vec<(String, String)>,
        body: String,
    },
    #[serde(rename = "ping")]
    Ping,
}

enum LocalInbound {
    Text(String),
    Binary(Vec<u8>),
    Close,
}

fn set_state(state: &Arc<Mutex<RelayState>>, next: RelayState) {
    if let Ok(mut guard) = state.lock() {
        *guard = next;
    }
}

fn sha256_hex(input: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(input.as_bytes());
    let digest = hasher.finalize();
    let mut out = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

fn set_ws_nonblocking(ws: &mut WebSocket<MaybeTlsStream<TcpStream>>) {
    match ws.get_mut() {
        MaybeTlsStream::Plain(tcp) => {
            let _ = tcp.set_read_timeout(None);
            let _ = tcp.set_write_timeout(None);
            let _ = tcp.set_nonblocking(true);
        }
        MaybeTlsStream::Rustls(tls) => {
            let tcp = tls.get_ref();
            let _ = tcp.set_read_timeout(None);
            let _ = tcp.set_write_timeout(None);
            let _ = tcp.set_nonblocking(true);
        }
        _ => {}
    }
}

fn is_would_block(err: &WsError) -> bool {
    matches!(
        err,
        WsError::Io(io_err)
            if matches!(io_err.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut)
    )
}

/// Drain `pending` messages into `ws` and flush any buffered frames without
/// dropping messages on `WouldBlock` or `WriteBufferFull`.
fn flush_ws_outbound<S: Read + Write>(
    ws: &mut WebSocket<S>,
    pending: &mut VecDeque<Message>,
    needs_flush: &mut bool,
) -> Result<bool, WsError> {
    let mut progressed = false;

    while let Some(msg) = pending.pop_front() {
        match ws.write(msg) {
            Ok(()) => {
                *needs_flush = true;
                progressed = true;
            }
            Err(WsError::WriteBufferFull(returned)) => {
                pending.push_front(*returned);
                *needs_flush = true;
                break;
            }
            Err(err) if is_would_block(&err) => {
                // `tungstenite::WebSocket::write` keeps the encoded frame in its
                // internal write buffer when the underlying stream blocks.
                *needs_flush = true;
                break;
            }
            Err(err) => return Err(err),
        }
    }

    if *needs_flush {
        match ws.flush() {
            Ok(()) => {
                *needs_flush = false;
                progressed = true;
            }
            Err(err) if is_would_block(&err) => {}
            Err(err) => return Err(err),
        }
    }

    Ok(progressed)
}

fn run_relay_loop(config: RelayConfig, stop: Arc<AtomicBool>, state: Arc<Mutex<RelayState>>) {
    let mut backoff_secs: u64 = 1;

    while !stop.load(Ordering::Relaxed) {
        set_state(&state, RelayState::Connecting);

        match connect_uplink(&config, &stop) {
            Ok(mut ws) => {
                if stop.load(Ordering::Relaxed) {
                    let _ = ws.close(None);
                    break;
                }
                backoff_secs = 1;
                set_state(
                    &state,
                    RelayState::Connected {
                        public_url: config.public_endpoint_url(),
                    },
                );
                set_ws_nonblocking(&mut ws);

                let disconnected_reason = pump_uplink(&config, &stop, &mut ws);
                let _ = ws.close(None);

                if stop.load(Ordering::Relaxed) {
                    break;
                }
                set_state(&state, RelayState::Error(disconnected_reason));
            }
            Err(err) => {
                if stop.load(Ordering::Relaxed) {
                    break;
                }
                set_state(&state, RelayState::Error(err));
            }
        }

        // Interruptible backoff sleep.
        let deadline = Instant::now() + Duration::from_secs(backoff_secs);
        while !stop.load(Ordering::Relaxed) && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(100));
        }
        backoff_secs = (backoff_secs * 2).min(15);
    }

    set_state(&state, RelayState::Stopped);
}

fn connect_tcp_with_timeout(
    host: &str,
    port: u16,
    timeout: Duration,
    stop: &AtomicBool,
) -> Result<TcpStream, String> {
    let addrs: Vec<_> = (host, port)
        .to_socket_addrs()
        .map_err(|e| format!("无法解析中继地址 {host}:{port}：{e}"))?
        .collect();
    if addrs.is_empty() {
        return Err(format!("中继地址未解析到任何 IP：{host}:{port}"));
    }
    let mut last_err = None;
    for addr in addrs {
        if stop.load(Ordering::Relaxed) {
            return Err("已停止".into());
        }
        match TcpStream::connect_timeout(&addr, timeout) {
            Ok(stream) => {
                let _ = stream.set_nodelay(true);
                let _ = stream.set_read_timeout(Some(timeout));
                let _ = stream.set_write_timeout(Some(timeout));
                return Ok(stream);
            }
            Err(err) => last_err = Some(err),
        }
    }
    Err(format!(
        "无法连接中继服务：{}",
        last_err
            .map(|e| e.to_string())
            .unwrap_or_else(|| "连接超时".into())
    ))
}

fn connect_uplink(
    config: &RelayConfig,
    stop: &AtomicBool,
) -> Result<WebSocket<MaybeTlsStream<TcpStream>>, String> {
    let url = config.host_ws_url();
    let mut request = url
        .into_client_request()
        .map_err(|e| format!("无效的中继地址：{e}"))?;

    let host = request
        .uri()
        .host()
        .ok_or_else(|| "中继地址缺少主机名".to_owned())?
        .trim_matches(|c| c == '[' || c == ']')
        .to_owned();
    let default_port = if request.uri().scheme_str() == Some("ws") {
        80
    } else {
        443
    };
    let port = request.uri().port_u16().unwrap_or(default_port);

    let headers = request.headers_mut();
    headers.insert(
        "X-Kumu-Host-Secret",
        HeaderValue::from_str(&config.host_secret).map_err(|e| format!("无效的主机密钥：{e}"))?,
    );
    let pub_hash = sha256_hex(&config.public_token);
    headers.insert(
        "X-Kumu-Public-Token-Hash",
        HeaderValue::from_str(&pub_hash).map_err(|e| format!("无法编码 Token 哈希：{e}"))?,
    );
    if let Some(key) = config
        .access_key
        .as_deref()
        .filter(|k| !k.trim().is_empty())
    {
        headers.insert(
            "X-Kumu-Relay-Key",
            HeaderValue::from_str(key.trim()).map_err(|e| format!("无效的中继访问密钥：{e}"))?,
        );
    }

    let tcp = connect_tcp_with_timeout(&host, port, CONNECT_TIMEOUT, stop)?;
    let (ws, _resp) =
        tungstenite::client_tls(request, tcp).map_err(|e| format!("无法连接中继服务：{e}"))?;
    Ok(ws)
}

fn pump_uplink(
    config: &RelayConfig,
    stop: &Arc<AtomicBool>,
    ws: &mut WebSocket<MaybeTlsStream<TcpStream>>,
) -> String {
    let (out_tx, out_rx): (Sender<HostToRelayMsg>, Receiver<HostToRelayMsg>) = mpsc::channel();
    let mut clients: HashMap<String, Sender<LocalInbound>> = HashMap::new();
    let mut pending_out: VecDeque<Message> = VecDeque::new();
    let mut needs_flush = false;
    let mut last_ping = Instant::now();
    let mut last_rx = Instant::now();
    let active_http = Arc::new(AtomicUsize::new(0));
    let is_https = config.is_https();

    let disconnect_reason = 'pump: loop {
        if stop.load(Ordering::Relaxed) {
            break 'pump "已停止".to_owned();
        }

        let mut progressed = false;

        // 1. Drain outbound messages queued by local client bridges / HTTP proxy workers.
        while pending_out.len() < MAX_PENDING_OUTBOUND {
            match out_rx.try_recv() {
                Ok(msg) => {
                    progressed = true;
                    if let HostToRelayMsg::Close { ref c, .. } = msg {
                        clients.remove(c);
                    }
                    if let Ok(json) = serde_json::to_string(&msg) {
                        pending_out.push_back(Message::Text(json.into()));
                    }
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => break,
            }
        }

        // 2. Periodic keepalive ping and dead-peer timeout.
        if last_rx.elapsed() >= PONG_TIMEOUT {
            break 'pump "中继心跳超时".to_owned();
        }
        if last_ping.elapsed() >= PING_INTERVAL {
            last_ping = Instant::now();
            if let Ok(json) = serde_json::to_string(&HostToRelayMsg::Ping) {
                pending_out.push_back(Message::Text(json.into()));
            }
        }

        match flush_ws_outbound(ws, &mut pending_out, &mut needs_flush) {
            Ok(did_work) => progressed |= did_work,
            Err(err) => break 'pump format!("中继发送失败：{err}"),
        }

        // 3. Read inbound frames from the relay.
        match ws.read() {
            Ok(Message::Text(text)) => {
                progressed = true;
                last_rx = Instant::now();
                if let Ok(msg) = serde_json::from_str::<RelayToHostMsg>(text.as_str()) {
                    match msg {
                        RelayToHostMsg::Open { c } => {
                            let (in_tx, in_rx) = mpsc::channel();
                            if let Some(old) = clients.insert(c.clone(), in_tx) {
                                let _ = old.send(LocalInbound::Close);
                            }
                            spawn_local_ws_bridge(
                                c,
                                config.local_port,
                                config.public_token.clone(),
                                is_https,
                                in_rx,
                                out_tx.clone(),
                                Arc::clone(stop),
                            );
                        }
                        RelayToHostMsg::Close { c } => {
                            if let Some(tx) = clients.remove(&c) {
                                let _ = tx.send(LocalInbound::Close);
                            }
                        }
                        RelayToHostMsg::Txt { c, d } => {
                            if let Some(tx) = clients.get(&c)
                                && tx.send(LocalInbound::Text(d)).is_err()
                            {
                                clients.remove(&c);
                            }
                        }
                        RelayToHostMsg::Bin { c, d } => {
                            if let Some(bytes) = b64_decode(&d)
                                && let Some(tx) = clients.get(&c)
                                && tx.send(LocalInbound::Binary(bytes)).is_err()
                            {
                                clients.remove(&c);
                            }
                        }
                        RelayToHostMsg::HttpReq {
                            id,
                            method,
                            path,
                            cookie,
                            auth,
                        } => {
                            if active_http.fetch_add(1, Ordering::AcqRel) >= MAX_CONCURRENT_HTTP {
                                active_http.fetch_sub(1, Ordering::AcqRel);
                                let _ = out_tx.send(HostToRelayMsg::HttpResp {
                                    id,
                                    status: 503,
                                    headers: vec![(
                                        "content-type".into(),
                                        "text/plain; charset=utf-8".into(),
                                    )],
                                    body: b64_encode(b"too many concurrent requests"),
                                });
                            } else {
                                let local_port = config.local_port;
                                let out = out_tx.clone();
                                let counter = Arc::clone(&active_http);
                                let spawned = thread::Builder::new()
                                    .name("kumu-relay-http".into())
                                    .spawn(move || {
                                        let resp = proxy_local_http(
                                            local_port, &method, &path, &cookie, &auth,
                                        );
                                        counter.fetch_sub(1, Ordering::AcqRel);
                                        let _ = out.send(HostToRelayMsg::HttpResp {
                                            id,
                                            status: resp.status,
                                            headers: resp.headers,
                                            body: b64_encode(&resp.body),
                                        });
                                    });
                                if spawned.is_err() {
                                    active_http.fetch_sub(1, Ordering::AcqRel);
                                }
                            }
                        }
                        RelayToHostMsg::Pong => {}
                    }
                }
            }
            Ok(Message::Ping(_)) => {
                // Tungstenite queues the Pong reply automatically; flush it promptly.
                progressed = true;
                last_rx = Instant::now();
                needs_flush = true;
            }
            Ok(Message::Pong(_)) => {
                progressed = true;
                last_rx = Instant::now();
            }
            Ok(Message::Close(_)) => break 'pump "中继连接已关闭".to_owned(),
            Ok(_) => {
                last_rx = Instant::now();
            }
            Err(err) if is_would_block(&err) => {}
            Err(err) => break 'pump format!("中继连接中断：{err}"),
        }

        if !progressed {
            thread::sleep(LOOP_SLEEP);
        }
    };

    for (_, tx) in clients.drain() {
        let _ = tx.send(LocalInbound::Close);
    }

    disconnect_reason
}

fn spawn_local_ws_bridge(
    client_id: String,
    local_port: u16,
    public_token: String,
    is_https: bool,
    in_rx: Receiver<LocalInbound>,
    out_tx: Sender<HostToRelayMsg>,
    stop: Arc<AtomicBool>,
) {
    let _ = thread::Builder::new()
        .name(format!("kumu-relay-client-{client_id}"))
        .spawn(move || {
            let local_url = format!("ws://127.0.0.1:{local_port}/");
            let Ok(mut req) = local_url.into_client_request() else {
                let _ = out_tx.send(HostToRelayMsg::Close {
                    c: client_id,
                    reason: Some("local request build failed".into()),
                });
                return;
            };
            if let Ok(auth_val) = HeaderValue::from_str(&format!("Bearer {public_token}")) {
                req.headers_mut().insert("Authorization", auth_val);
            }
            req.headers_mut()
                .insert("X-Forwarded-For", HeaderValue::from_static("relay"));
            if is_https {
                req.headers_mut()
                    .insert("X-Forwarded-Proto", HeaderValue::from_static("https"));
            }

            let Ok(tcp) =
                connect_tcp_with_timeout("127.0.0.1", local_port, Duration::from_secs(4), &stop)
            else {
                let _ = out_tx.send(HostToRelayMsg::Close {
                    c: client_id,
                    reason: Some("local bridge unavailable".into()),
                });
                return;
            };
            let Ok((mut local_ws, _)) = tungstenite::client_tls(req, tcp) else {
                let _ = out_tx.send(HostToRelayMsg::Close {
                    c: client_id,
                    reason: Some("local bridge unavailable".into()),
                });
                return;
            };

            set_ws_nonblocking(&mut local_ws);
            let mut pending_local: VecDeque<Message> = VecDeque::new();
            let mut needs_flush = false;

            'bridge: loop {
                if stop.load(Ordering::Relaxed) {
                    break 'bridge;
                }

                let mut progressed = false;

                // Inbound from relay -> local remote bridge.
                while pending_local.len() < MAX_PENDING_OUTBOUND {
                    match in_rx.try_recv() {
                        Ok(LocalInbound::Text(text)) => {
                            progressed = true;
                            pending_local.push_back(Message::Text(text.into()));
                        }
                        Ok(LocalInbound::Binary(bytes)) => {
                            progressed = true;
                            pending_local.push_back(Message::Binary(bytes.into()));
                        }
                        Ok(LocalInbound::Close) | Err(TryRecvError::Disconnected) => {
                            let _ = local_ws.close(None);
                            return;
                        }
                        Err(TryRecvError::Empty) => break,
                    }
                }

                match flush_ws_outbound(&mut local_ws, &mut pending_local, &mut needs_flush) {
                    Ok(did_work) => progressed |= did_work,
                    Err(_) => {
                        let _ = out_tx.send(HostToRelayMsg::Close {
                            c: client_id,
                            reason: None,
                        });
                        return;
                    }
                }

                // Outbound from local remote bridge -> relay.
                match local_ws.read() {
                    Ok(Message::Text(text)) => {
                        progressed = true;
                        if out_tx
                            .send(HostToRelayMsg::Txt {
                                c: client_id.clone(),
                                d: text.to_string(),
                            })
                            .is_err()
                        {
                            break 'bridge;
                        }
                    }
                    Ok(Message::Binary(bytes)) => {
                        progressed = true;
                        if out_tx
                            .send(HostToRelayMsg::Bin {
                                c: client_id.clone(),
                                d: b64_encode(&bytes),
                            })
                            .is_err()
                        {
                            break 'bridge;
                        }
                    }
                    Ok(Message::Ping(_)) => {
                        progressed = true;
                        needs_flush = true;
                    }
                    Ok(Message::Close(_)) => {
                        let _ = out_tx.send(HostToRelayMsg::Close {
                            c: client_id,
                            reason: None,
                        });
                        break 'bridge;
                    }
                    Ok(_) => {}
                    Err(err) if is_would_block(&err) => {}
                    Err(_) => {
                        let _ = out_tx.send(HostToRelayMsg::Close {
                            c: client_id,
                            reason: None,
                        });
                        break 'bridge;
                    }
                }

                if !progressed {
                    thread::sleep(LOOP_SLEEP);
                }
            }

            let _ = local_ws.close(None);
        });
}

struct LocalHttpResponse {
    status: u16,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

fn proxy_local_http(
    local_port: u16,
    method: &str,
    path: &str,
    cookie: &str,
    auth: &str,
) -> LocalHttpResponse {
    let error_resp = |status: u16, msg: &str| LocalHttpResponse {
        status,
        headers: vec![("content-type".into(), "text/plain; charset=utf-8".into())],
        body: msg.as_bytes().to_vec(),
    };

    if !path.starts_with('/') || path.contains(|c: char| c.is_control() || c.is_whitespace()) {
        return error_resp(400, "invalid path");
    }
    let safe_method = match method {
        "GET" => "GET",
        "HEAD" => "HEAD",
        _ => return error_resp(405, "method not allowed"),
    };

    let addr = std::net::SocketAddr::from(([127, 0, 0, 1], local_port));
    let Ok(mut stream) = TcpStream::connect_timeout(&addr, Duration::from_secs(3)) else {
        return error_resp(502, "local bridge unreachable");
    };
    let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));

    let mut req = format!(
        "{safe_method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{local_port}\r\nX-Forwarded-For: relay\r\nConnection: close\r\n"
    );
    if !cookie.is_empty() && !cookie.contains(['\r', '\n']) {
        req.push_str(&format!("Cookie: {cookie}\r\n"));
    }
    if !auth.is_empty() && !auth.contains(['\r', '\n']) {
        req.push_str(&format!("Authorization: {auth}\r\n"));
    }
    req.push_str("\r\n");

    if stream.write_all(req.as_bytes()).is_err() {
        return error_resp(502, "failed to write local request");
    }

    let mut raw = Vec::new();
    let mut buf = [0u8; 8192];
    loop {
        match stream.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                if raw.len() + n > MAX_HTTP_RESPONSE_BYTES {
                    return error_resp(502, "artifact response too large");
                }
                raw.extend_from_slice(&buf[..n]);
            }
            Err(err) if err.kind() == ErrorKind::Interrupted => continue,
            Err(_) => return error_resp(502, "local bridge read error"),
        }
    }

    let Some(split) = raw.windows(4).position(|w| w == b"\r\n\r\n") else {
        return error_resp(502, "malformed local HTTP response");
    };
    let head = String::from_utf8_lossy(&raw[..split]);
    let body = raw[split + 4..].to_vec();

    let mut lines = head.lines();
    let status = lines
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|code| code.parse::<u16>().ok())
        .unwrap_or(502);

    let mut headers = Vec::new();
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            let key = k.trim().to_ascii_lowercase();
            if matches!(
                key.as_str(),
                "content-type"
                    | "cache-control"
                    | "content-security-policy"
                    | "referrer-policy"
                    | "x-content-type-options"
            ) {
                headers.push((key, v.trim().to_owned()));
            }
        }
    }

    LocalHttpResponse {
        status,
        headers,
        body,
    }
}

fn b64_encode(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = if chunk.len() > 1 { chunk[1] as u32 } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] as u32 } else { 0 };
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((triple >> 18) & 0x3F) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3F) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((triple >> 6) & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(triple & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

fn b64_decode(input: &str) -> Option<Vec<u8>> {
    fn val(b: u8) -> Option<u32> {
        match b {
            b'A'..=b'Z' => Some((b - b'A') as u32),
            b'a'..=b'z' => Some((b - b'a' + 26) as u32),
            b'0'..=b'9' => Some((b - b'0' + 52) as u32),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    }

    let bytes: Vec<u8> = input.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    if bytes.is_empty() {
        return Some(Vec::new());
    }
    if !bytes.len().is_multiple_of(4) {
        return None;
    }

    let mut out = Vec::with_capacity((bytes.len() / 4) * 3);
    let (chunks, _) = bytes.as_chunks::<4>();
    let last_chunk_idx = chunks.len() - 1;
    for (idx, chunk) in chunks.iter().enumerate() {
        let a = val(chunk[0])?;
        let b = val(chunk[1])?;
        let pad2 = chunk[2] == b'=';
        let pad3 = chunk[3] == b'=';
        if (pad2 && !pad3) || ((pad2 || pad3) && idx != last_chunk_idx) {
            return None;
        }
        let c = if pad2 { 0 } else { val(chunk[2])? };
        let d = if pad3 { 0 } else { val(chunk[3])? };
        let triple = (a << 18) | (b << 12) | (c << 6) | d;
        out.push(((triple >> 16) & 0xFF) as u8);
        if !pad2 {
            out.push(((triple >> 8) & 0xFF) as u8);
        }
        if !pad3 {
            out.push((triple & 0xFF) as u8);
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    #[test]
    fn normalizes_relay_urls() {
        assert_eq!(
            normalize_relay_url("kumu.yankewei.site"),
            Some("https://kumu.yankewei.site".into())
        );
        assert_eq!(
            normalize_relay_url("wss://relay.example.com/"),
            Some("https://relay.example.com".into())
        );
        assert_eq!(
            normalize_relay_url("http://127.0.0.1:8787/"),
            Some("http://127.0.0.1:8787".into())
        );
        assert_eq!(normalize_relay_url(""), None);
        assert_eq!(normalize_relay_url("https://bad host"), None);
        assert_eq!(normalize_relay_url("https://relay.example.com?x=1"), None);
        assert_eq!(normalize_relay_url("https://relay.example.com#frag"), None);
    }

    #[test]
    fn base64_round_trips_and_rejects_malformed_padding() {
        for sample in [b"".as_slice(), b"a", b"ab", b"abc", b"hello kumu\x00\xff"] {
            let enc = b64_encode(sample);
            assert_eq!(b64_decode(&enc).as_deref(), Some(sample));
        }
        assert_eq!(b64_decode("AA=A"), None);
        assert_eq!(b64_decode("AA==AAAA"), None);
    }

    #[test]
    fn proxy_local_http_forwards_headers_and_rejects_bad_paths() {
        assert_eq!(proxy_local_http(1, "GET", "/bad path", "", "").status, 400);
        assert_eq!(proxy_local_http(1, "POST", "/health", "", "").status, 405);

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = listener.local_addr().unwrap().port();
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept");
            let mut req_buf = [0u8; 1024];
            let n = stream.read(&mut req_buf).expect("read req");
            let req_text = String::from_utf8_lossy(&req_buf[..n]);
            assert!(req_text.contains("GET /d/dev1/artifacts/h1/index.html HTTP/1.1"));
            assert!(req_text.contains("Cookie: kumu_artifact_token=abc"));
            assert!(req_text.contains("Authorization: Bearer tok"));
            let _ = stream.write_all(
                b"HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nReferrer-Policy: no-referrer\r\nX-Ignored: drop\r\n\r\n<h1>ok</h1>",
            );
        });

        let resp = proxy_local_http(
            port,
            "GET",
            "/d/dev1/artifacts/h1/index.html",
            "kumu_artifact_token=abc",
            "Bearer tok",
        );
        server.join().expect("server join");

        assert_eq!(resp.status, 200);
        assert_eq!(resp.body, b"<h1>ok</h1>");
        assert!(
            resp.headers
                .iter()
                .any(|(k, v)| k == "referrer-policy" && v == "no-referrer")
        );
        assert!(!resp.headers.iter().any(|(k, _)| k == "x-ignored"));
    }
}

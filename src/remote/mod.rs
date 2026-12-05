use std::collections::HashMap;
use std::io::ErrorKind;
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use futures::channel::mpsc::UnboundedSender;
use serde_json::{Value, json};
use tungstenite::handshake::server::{ErrorResponse, Request, Response};
use tungstenite::http::StatusCode;
use tungstenite::protocol::WebSocketConfig;
use tungstenite::{Message, accept_hdr_with_config};

use kumu_protocol::{
    FRAME_INPUT, FRAME_OUTPUT, FRAME_SNAPSHOT, PROTOCOL_VERSION, PaneTarget, RpcError, RpcRequest,
    RpcResponse, decode_binary_frame, encode_binary_frame,
};

use crate::control::{AttachedPane, Command, ControlError};

/// Same ceiling as the Unix control socket.
const MAX_CONNECTIONS: usize = 32;
/// One request is a pane id plus a reply; a megabyte is already generous.
const MAX_MESSAGE_BYTES: usize = 256 * 1024;
/// An idle phone connection is dropped rather than held forever.
const IDLE_TIMEOUT: Duration = Duration::from_secs(600);
/// Short socket poll slice so server-pushed PTY binary frames flush promptly
/// while waiting for client messages.
const POLL_SLICE: Duration = Duration::from_millis(10);
/// Bounded write timeout so a stalled mobile client cannot block `detach_all`.
const WRITE_TIMEOUT: Duration = Duration::from_secs(5);
/// Bounded outgoing WebSocket queue per client; if a slow client fills it, we
/// disconnect that client instead of accumulating unbounded memory.
const OUTGOING_QUEUE_CAPACITY: usize = 256;
/// How long an attach / input control command waits for the UI thread.
const COMMAND_TIMEOUT: Duration = Duration::from_secs(5);

/// Live handle for a running remote WebSocket bridge. Dropping or calling
/// [`RemoteHandle::stop`] closes the listener and drops active client sessions.
pub struct RemoteHandle {
    port: u16,
    token: String,
    bind_all: bool,
    stop: Arc<AtomicBool>,
    active: Arc<AtomicUsize>,
}

impl RemoteHandle {
    pub fn port(&self) -> u16 {
        self.port
    }

    pub fn token(&self) -> &str {
        &self.token
    }

    pub fn bind_all(&self) -> bool {
        self.bind_all
    }

    pub fn active_connections(&self) -> usize {
        self.active.load(Ordering::Acquire)
    }

    pub fn stop(&self) {
        if !self.stop.swap(true, Ordering::AcqRel) {
            // Wake the blocking `accept()` loop cleanly.
            let _ = TcpStream::connect_timeout(
                &std::net::SocketAddr::from(([127, 0, 0, 1], self.port)),
                Duration::from_millis(50),
            );
        }
    }
}

impl Drop for RemoteHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

/// One reachable IPv4 address offered in the desktop QR pairing dialog.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NetworkAddress {
    pub label: String,
    pub host: String,
    pub is_loopback: bool,
}

/// Generate a 128-bit random hex token from `/dev/urandom` (falling back to
/// monotonic clock + pid entropy if unavailable).
pub fn generate_token() -> String {
    let mut bytes = [0u8; 16];
    let filled = std::fs::File::open("/dev/urandom")
        .and_then(|mut f| std::io::Read::read_exact(&mut f, &mut bytes))
        .is_ok();
    if !filled {
        use sha2::{Digest, Sha256};
        let mut hasher = Sha256::new();
        hasher.update(std::process::id().to_le_bytes());
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        hasher.update(nanos.to_le_bytes());
        let digest = hasher.finalize();
        bytes.copy_from_slice(&digest[..16]);
    }
    let mut out = String::with_capacity(32);
    for b in bytes {
        use std::fmt::Write as _;
        let _ = write!(out, "{b:02x}");
    }
    out
}

/// Build the deep link encoded into the pairing QR code.
pub fn connect_url(host: &str, port: u16, token: &str) -> String {
    format!("kumu://connect?h={host}&p={port}&t={token}")
}

/// Render a high-contrast SVG QR code for the pairing deep link.
pub fn qr_svg(content: &str) -> Option<String> {
    use qrcode::QrCode;
    use qrcode::render::svg;

    let code = QrCode::new(content.as_bytes()).ok()?;
    let markup = code
        .render::<svg::Color>()
        .min_dimensions(180, 180)
        .dark_color(svg::Color("#111111"))
        .light_color(svg::Color("#ffffff"))
        .quiet_zone(true)
        .build();
    Some(markup)
}

/// Discover reachable IPv4 addresses on this machine (Tailscale, LAN, loopback).
pub fn detect_addresses() -> Vec<NetworkAddress> {
    let mut tailscale = Vec::new();
    let mut lan = Vec::new();

    #[cfg(target_os = "macos")]
    unsafe {
        let mut addrs: *mut libc::ifaddrs = std::ptr::null_mut();
        if libc::getifaddrs(&mut addrs) == 0 && !addrs.is_null() {
            let mut cur = addrs;
            while !cur.is_null() {
                let ifa = &*cur;
                cur = ifa.ifa_next;
                if ifa.ifa_addr.is_null() || (ifa.ifa_flags as i32 & libc::IFF_UP) == 0 {
                    continue;
                }
                if (*ifa.ifa_addr).sa_family as i32 != libc::AF_INET {
                    continue;
                }
                let sin = &*(ifa.ifa_addr as *const libc::sockaddr_in);
                let octets = u32::from_be(sin.sin_addr.s_addr).to_be_bytes();
                let ip = std::net::Ipv4Addr::from(octets);
                if ip.is_loopback() || ip.is_link_local() || ip.is_unspecified() {
                    continue;
                }
                let ip_str = ip.to_string();
                // Tailscale CGNAT range: 100.64.0.0/10
                if octets[0] == 100 && (64..=127).contains(&octets[1]) {
                    if !tailscale.iter().any(|a: &NetworkAddress| a.host == ip_str) {
                        tailscale.push(NetworkAddress {
                            label: "Tailscale".into(),
                            host: ip_str,
                            is_loopback: false,
                        });
                    }
                } else if ip.is_private() && !lan.iter().any(|a: &NetworkAddress| a.host == ip_str)
                {
                    lan.push(NetworkAddress {
                        label: "局域网".into(),
                        host: ip_str,
                        is_loopback: false,
                    });
                }
            }
            libc::freeifaddrs(addrs);
        }
    }

    let mut result = Vec::new();
    result.extend(tailscale);
    result.extend(lan);
    result.push(NetworkAddress {
        label: "本机 (模拟器)".into(),
        host: "127.0.0.1".into(),
        is_loopback: true,
    });
    result
}

/// Bind the bridge on loopback (`127.0.0.1`) and start accepting connections.
/// Returns the actual port (useful when `port` is 0 in tests).
#[cfg_attr(not(test), allow(dead_code))]
pub fn start(commands: UnboundedSender<Command>, port: u16, token: String) -> std::io::Result<u16> {
    let handle = start_with_bind(commands, false, port, token)?;
    let port = handle.port();
    // Preserve legacy fire-and-forget semantics for env-var & unit test callers.
    std::mem::forget(handle);
    Ok(port)
}

/// Bind the bridge on `0.0.0.0` (when `bind_all`) or `127.0.0.1` and return a
/// stoppable [`RemoteHandle`].
pub fn start_with_bind(
    commands: UnboundedSender<Command>,
    bind_all: bool,
    port: u16,
    token: String,
) -> std::io::Result<RemoteHandle> {
    if token.is_empty() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "a non-empty remote token is required",
        ));
    }
    let bind_ip = if bind_all { "0.0.0.0" } else { "127.0.0.1" };
    let listener = TcpListener::bind((bind_ip, port))?;
    let port = listener.local_addr()?.port();
    let active = Arc::new(AtomicUsize::new(0));
    let stop = Arc::new(AtomicBool::new(false));
    let thread_active = Arc::clone(&active);
    let thread_stop = Arc::clone(&stop);
    let thread_token = token.clone();
    std::thread::Builder::new()
        .name("kumu-remote".into())
        .spawn(move || {
            for stream in listener.incoming().flatten() {
                if thread_stop.load(Ordering::Acquire) {
                    drop(stream);
                    break;
                }
                if thread_active.fetch_add(1, Ordering::AcqRel) >= MAX_CONNECTIONS {
                    thread_active.fetch_sub(1, Ordering::AcqRel);
                    drop(stream);
                    continue;
                }
                let guard = ConnectionGuard(Arc::clone(&thread_active));
                let commands = commands.clone();
                let token = thread_token.clone();
                let client_stop = Arc::clone(&thread_stop);
                let _ = std::thread::Builder::new()
                    .name("kumu-remote-client".into())
                    .spawn(move || {
                        let _guard = guard;
                        serve(stream, commands, token, client_stop);
                    });
            }
        })?;
    Ok(RemoteHandle {
        port,
        token,
        bind_all,
        stop,
        active,
    })
}

/// Decrements the live-connection count when a client thread ends.
struct ConnectionGuard(Arc<AtomicUsize>);

impl Drop for ConnectionGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

struct AttachedSession {
    stop: Arc<AtomicBool>,
    orig_cols: u16,
    orig_rows: u16,
    resized: bool,
}

// `tungstenite` fixes the handshake callback's error type to `ErrorResponse`,
// which is large; boxing it is not possible without changing the API.
#[allow(clippy::result_large_err)]
fn serve(
    stream: TcpStream,
    commands: UnboundedSender<Command>,
    token: String,
    server_stop: Arc<AtomicBool>,
) {
    let callback = move |request: &Request, response: Response| {
        if authorized(request, &token) {
            Ok(response)
        } else {
            let mut response = ErrorResponse::new(Some("unauthorized".to_string()));
            *response.status_mut() = StatusCode::UNAUTHORIZED;
            Err(response)
        }
    };
    let config = WebSocketConfig::default()
        .max_message_size(Some(MAX_MESSAGE_BYTES))
        .max_frame_size(Some(MAX_MESSAGE_BYTES));
    let mut socket = match accept_hdr_with_config(stream, callback, Some(config)) {
        Ok(socket) => socket,
        Err(_) => return,
    };
    let _ = socket.get_mut().set_read_timeout(Some(POLL_SLICE));
    let _ = socket.get_mut().set_write_timeout(Some(WRITE_TIMEOUT));
    let (out_tx, out_rx) = mpsc::sync_channel::<Message>(OUTGOING_QUEUE_CAPACITY);
    let client_abort = Arc::new(AtomicBool::new(false));
    let mut attached: HashMap<u64, AttachedSession> = HashMap::new();
    let mut last_activity = Instant::now();

    loop {
        if server_stop.load(Ordering::Acquire) || client_abort.load(Ordering::Acquire) {
            let _ = socket.close(None);
            break;
        }
        let mut flushed_any = false;
        while let Ok(msg) = out_rx.try_recv() {
            flushed_any = true;
            if socket.send(msg).is_err() {
                detach_all(&commands, &mut attached);
                return;
            }
        }
        if flushed_any {
            last_activity = Instant::now();
        }

        match socket.read() {
            Ok(Message::Text(text)) => {
                last_activity = Instant::now();
                if let Some(reply) = handle(
                    &commands,
                    text.as_str(),
                    &out_tx,
                    &client_abort,
                    &mut attached,
                ) && socket.send(Message::Text(reply.into())).is_err()
                {
                    break;
                }
            }
            Ok(Message::Binary(bytes)) => {
                last_activity = Instant::now();
                handle_binary(&commands, bytes.as_ref());
            }
            Ok(Message::Ping(payload)) => {
                last_activity = Instant::now();
                let _ = socket.send(Message::Pong(payload));
            }
            Ok(Message::Close(_)) => break,
            Ok(_) => {}
            Err(tungstenite::Error::Io(ref err))
                if matches!(err.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) =>
            {
                if attached.is_empty() && last_activity.elapsed() >= IDLE_TIMEOUT {
                    break;
                }
            }
            Err(_) => break,
        }
    }
    detach_all(&commands, &mut attached);
}

fn detach_session(commands: &UnboundedSender<Command>, pane_id: u64, session: AttachedSession) {
    session.stop.store(true, Ordering::Relaxed);
    if session.resized && session.orig_cols > 0 && session.orig_rows > 0 {
        let (reply_tx, reply_rx) = mpsc::channel();
        if commands
            .unbounded_send(Command::Resize {
                target: PaneTarget::Id(pane_id),
                cols: session.orig_cols,
                rows: session.orig_rows,
                clamp: false,
                reply: reply_tx,
            })
            .is_ok()
        {
            let _ = reply_rx.recv_timeout(COMMAND_TIMEOUT);
        }
    }
}

fn detach_all(commands: &UnboundedSender<Command>, attached: &mut HashMap<u64, AttachedSession>) {
    for (pane_id, session) in attached.drain() {
        detach_session(commands, pane_id, session);
    }
}

fn handle_binary(commands: &UnboundedSender<Command>, bytes: &[u8]) {
    let Some((kind, pane_id, payload)) = decode_binary_frame(bytes) else {
        return;
    };
    if kind != FRAME_INPUT || payload.is_empty() {
        return;
    }
    let (reply_tx, reply_rx) = mpsc::channel();
    if commands
        .unbounded_send(Command::Input {
            target: PaneTarget::Id(pane_id),
            bytes: payload.to_vec(),
            reply: reply_tx,
        })
        .is_ok()
    {
        let _ = reply_rx.recv_timeout(COMMAND_TIMEOUT);
    }
}

fn authorized(request: &Request, token: &str) -> bool {
    let expected = token.as_bytes();
    let bearer = format!("Bearer {token}");
    let header_ok = request
        .headers()
        .get("authorization")
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| constant_time_eq(value.as_bytes(), bearer.as_bytes()));
    let query_ok = request.uri().query().is_some_and(|query| {
        query.split('&').any(|pair| {
            pair.strip_prefix("token=")
                .is_some_and(|value| constant_time_eq(value.as_bytes(), expected))
        })
    });
    header_ok || query_ok
}

/// Compare without leaking the matching prefix length through timing.
fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (left, right) in a.iter().zip(b) {
        diff |= left ^ right;
    }
    diff == 0
}

fn handle(
    commands: &UnboundedSender<Command>,
    text: &str,
    out_tx: &mpsc::SyncSender<Message>,
    client_abort: &Arc<AtomicBool>,
    attached: &mut HashMap<u64, AttachedSession>,
) -> Option<String> {
    let request: RpcRequest = match serde_json::from_str(text) {
        Ok(request) => request,
        Err(error) => {
            return Some(serialize(RpcResponse {
                jsonrpc: "2.0".into(),
                id: 0,
                result: None,
                error: Some(RpcError {
                    code: -32700,
                    message: format!("parse error: {error}"),
                    data: None,
                }),
            }));
        }
    };
    // Notifications (no id) are not answered; M0 has no client→server events.
    let id = request.id?;
    let response = match dispatch(
        commands,
        &request.method,
        request.params,
        out_tx,
        client_abort,
        attached,
    ) {
        Ok(result) => RpcResponse {
            jsonrpc: "2.0".into(),
            id,
            result: Some(result),
            error: None,
        },
        Err(error) => RpcResponse {
            jsonrpc: "2.0".into(),
            id,
            result: None,
            error: Some(RpcError {
                code: -32000,
                message: error.message.clone(),
                data: Some(json!({ "kind": error.kind })),
            }),
        },
    };
    Some(serialize(response))
}

fn dispatch(
    commands: &UnboundedSender<Command>,
    method: &str,
    params: Value,
    out_tx: &mpsc::SyncSender<Message>,
    client_abort: &Arc<AtomicBool>,
    attached: &mut HashMap<u64, AttachedSession>,
) -> Result<Value, ControlError> {
    if method == "host.info" {
        return Ok(json!({
            "name": "Kumu",
            "version": env!("CARGO_PKG_VERSION"),
            "protocolVersion": PROTOCOL_VERSION,
            "pid": std::process::id(),
            "platform": std::env::consts::OS,
        }));
    }
    if method == "rpc.ping" {
        return Ok(json!({ "pong": true }));
    }
    if method == "pane.attach" {
        return handle_attach(commands, params, out_tx, client_abort, attached);
    }
    if method == "pane.resize" {
        return handle_resize(commands, params, attached);
    }
    if method == "project.list" {
        let (reply_tx, reply_rx) = mpsc::channel();
        commands
            .unbounded_send(Command::Projects { reply: reply_tx })
            .map_err(|_| ControlError::new("unavailable", "control loop closed"))?;
        let projects = reply_rx
            .recv_timeout(COMMAND_TIMEOUT)
            .map_err(|_| ControlError::new("timeout", "project.list timed out"))??;
        return Ok(json!({ "projects": projects }));
    }
    if method == "pane.new" {
        let project = params.get("project").and_then(Value::as_i64);
        let (reply_tx, reply_rx) = mpsc::channel();
        commands
            .unbounded_send(Command::NewTerminal {
                project,
                reply: reply_tx,
            })
            .map_err(|_| ControlError::new("unavailable", "control loop closed"))?;
        let pane = reply_rx
            .recv_timeout(COMMAND_TIMEOUT)
            .map_err(|_| ControlError::new("timeout", "pane.new timed out"))??;
        return serde_json::to_value(pane)
            .map_err(|error| ControlError::new("internal", error.to_string()));
    }
    if method == "pane.detach" {
        if let Some(pane_id) = params.get("pane").and_then(Value::as_u64) {
            if let Some(session) = attached.remove(&pane_id) {
                detach_session(commands, pane_id, session);
            }
        } else {
            detach_all(commands, attached);
        }
        return Ok(json!({ "detached": true }));
    }
    let request = kumu_protocol::request_from_rpc(method, params)
        .map_err(|message| ControlError::new("badRequest", message))?;
    // Authenticated mobile users may interact with both agent and plain shell
    // panes, whereas the local Unix socket keeps the agent-only guard.
    match request {
        kumu_protocol::Request::Send {
            pane,
            from,
            text,
            enter,
        } => {
            let (reply_tx, reply_rx) = mpsc::channel();
            commands
                .unbounded_send(Command::Send {
                    target: pane,
                    from,
                    text,
                    enter,
                    allow_shell: true,
                    reply: reply_tx,
                })
                .map_err(|_| ControlError::new("unavailable", "control loop closed"))?;
            let result = reply_rx
                .recv_timeout(COMMAND_TIMEOUT)
                .map_err(|_| ControlError::new("timeout", "pane.send timed out"))??;
            serde_json::to_value(result)
                .map_err(|error| ControlError::new("internal", error.to_string()))
        }
        kumu_protocol::Request::Key { pane, from, key } => {
            let (reply_tx, reply_rx) = mpsc::channel();
            commands
                .unbounded_send(Command::Key {
                    target: pane,
                    from,
                    key,
                    allow_shell: true,
                    reply: reply_tx,
                })
                .map_err(|_| ControlError::new("unavailable", "control loop closed"))?;
            let result = reply_rx
                .recv_timeout(COMMAND_TIMEOUT)
                .map_err(|_| ControlError::new("timeout", "pane.key timed out"))??;
            serde_json::to_value(result)
                .map_err(|error| ControlError::new("internal", error.to_string()))
        }
        other => crate::control::ask(commands, other),
    }
}

fn handle_resize(
    commands: &UnboundedSender<Command>,
    params: Value,
    attached: &mut HashMap<u64, AttachedSession>,
) -> Result<Value, ControlError> {
    let target: PaneTarget = params
        .get("pane")
        .cloned()
        .ok_or_else(|| ControlError::new("badRequest", "missing 'pane' parameter"))
        .and_then(|value| {
            serde_json::from_value(value)
                .map_err(|error| ControlError::new("badRequest", error.to_string()))
        })?;
    let cols = params
        .get("cols")
        .and_then(Value::as_u64)
        .and_then(|v| u16::try_from(v).ok())
        .ok_or_else(|| ControlError::new("badRequest", "invalid 'cols' parameter"))?;
    let rows = params
        .get("rows")
        .and_then(Value::as_u64)
        .and_then(|v| u16::try_from(v).ok())
        .ok_or_else(|| ControlError::new("badRequest", "invalid 'rows' parameter"))?;

    let (reply_tx, reply_rx) = mpsc::channel();
    commands
        .unbounded_send(Command::Resize {
            target,
            cols,
            rows,
            clamp: true,
            reply: reply_tx,
        })
        .map_err(|_| ControlError::new("unavailable", "control loop closed"))?;
    let resized = reply_rx
        .recv_timeout(COMMAND_TIMEOUT)
        .map_err(|_| ControlError::new("timeout", "resize timed out"))??;

    if let Some(session) = attached.get_mut(&resized.pane.id) {
        session.resized = true;
    }

    serde_json::to_value(resized).map_err(|error| ControlError::new("internal", error.to_string()))
}

fn handle_attach(
    commands: &UnboundedSender<Command>,
    params: Value,
    out_tx: &mpsc::SyncSender<Message>,
    client_abort: &Arc<AtomicBool>,
    attached: &mut HashMap<u64, AttachedSession>,
) -> Result<Value, ControlError> {
    let target: PaneTarget = params
        .get("pane")
        .cloned()
        .ok_or_else(|| ControlError::new("badRequest", "missing 'pane' parameter"))
        .and_then(|value| {
            serde_json::from_value(value)
                .map_err(|error| ControlError::new("badRequest", error.to_string()))
        })?;
    let (reply_tx, reply_rx) = mpsc::channel();
    commands
        .unbounded_send(Command::Attach {
            target,
            reply: reply_tx,
        })
        .map_err(|_| ControlError::new("unavailable", "control loop closed"))?;
    let AttachedPane {
        pane,
        cols,
        rows,
        initial_ansi,
        rx,
    } = reply_rx
        .recv_timeout(COMMAND_TIMEOUT)
        .map_err(|_| ControlError::new("timeout", "attach timed out"))??;

    let pane_id = pane.id;
    let stop = Arc::new(AtomicBool::new(false));
    if let Some(old_session) = attached.insert(
        pane_id,
        AttachedSession {
            stop: Arc::clone(&stop),
            orig_cols: cols,
            orig_rows: rows,
            resized: false,
        },
    ) {
        old_session.stop.store(true, Ordering::Relaxed);
    }

    // Queue the initial ANSI redraw snapshot right after the RPC reply so the
    // client's terminal emulator starts from an exact copy of the host screen.
    let snapshot_frame = encode_binary_frame(FRAME_SNAPSHOT, pane_id, &initial_ansi);
    if out_tx
        .try_send(Message::Binary(snapshot_frame.into()))
        .is_err()
    {
        client_abort.store(true, Ordering::Release);
    }

    let tx = out_tx.clone();
    let abort = Arc::clone(client_abort);
    let _ = std::thread::Builder::new()
        .name(format!("kumu-remote-pty-{pane_id}"))
        .spawn(move || {
            while !stop.load(Ordering::Relaxed) && !abort.load(Ordering::Acquire) {
                match rx.recv_timeout(Duration::from_millis(50)) {
                    Ok(chunk) => {
                        let frame = encode_binary_frame(FRAME_OUTPUT, pane_id, &chunk);
                        if tx.try_send(Message::Binary(frame.into())).is_err() {
                            abort.store(true, Ordering::Release);
                            break;
                        }
                    }
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                }
            }
        });

    Ok(json!({
        "pane": pane,
        "cols": cols,
        "rows": rows,
    }))
}

fn serialize(response: RpcResponse) -> String {
    serde_json::to_string(&response).unwrap_or_else(|error| {
        format!(
            r#"{{"jsonrpc":"2.0","id":0,"error":{{"code":-32603,"message":"serialize: {error}"}}}}"#
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures::StreamExt;
    use kumu_protocol::{PaneContent, PaneSummary, SendResult};
    use tungstenite::connect;

    fn summary(id: u64) -> PaneSummary {
        PaneSummary {
            id,
            project: 1,
            project_name: "kumu".into(),
            title: "claude".into(),
            command: "claude".into(),
            cwd: "/tmp/kumu".into(),
            agent: Some("claude".into()),
            focused: true,
            selected: true,
            project_path: "/tmp/kumu".into(),
            agent_session_id: Some("session-1".into()),
            tab_name: "main".into(),
            state: "waiting".into(),
            attention: None,
            unread: true,
            cols: 120,
            rows: 38,
            exited: false,
        }
    }

    fn fake_host() -> u16 {
        let (tx, mut rx) = futures::channel::mpsc::unbounded();
        std::thread::spawn(move || {
            futures::executor::block_on(async move {
                while let Some(command) = rx.next().await {
                    match command {
                        Command::Panes { reply } => {
                            let _ = reply.send(Ok(vec![summary(1)]));
                        }
                        Command::Read { reply, .. } => {
                            let _ = reply.send(Ok(PaneContent {
                                pane: summary(1),
                                text: "hello".into(),
                            }));
                        }
                        Command::Key { reply, .. } => {
                            let _ = reply.send(Ok(summary(1)));
                        }
                        Command::Send { reply, .. } => {
                            let _ = reply.send(Ok(SendResult {
                                pane: summary(1),
                                submitted: true,
                            }));
                        }
                        Command::Attach { reply, .. } => {
                            let (pty_tx, pty_rx) = mpsc::channel();
                            let _ = pty_tx.send(b"\x1b[32mlive\x1b[0m".to_vec());
                            let _ = reply.send(Ok(AttachedPane {
                                pane: summary(1),
                                cols: 120,
                                rows: 38,
                                initial_ansi: b"\x1b[2Jinit".to_vec(),
                                rx: pty_rx,
                            }));
                        }
                        Command::Input { bytes, reply, .. } => {
                            assert_eq!(bytes, b"y\r");
                            let _ = reply.send(Ok(summary(1)));
                        }
                        Command::Resize {
                            cols,
                            rows,
                            clamp,
                            reply,
                            ..
                        } => {
                            let (cols, rows) = if clamp {
                                (cols.clamp(20, 300), rows.clamp(5, 120))
                            } else {
                                (cols.max(1), rows.max(1))
                            };
                            let _ = reply.send(Ok(crate::control::ResizeResult {
                                pane: summary(1),
                                cols,
                                rows,
                            }));
                        }
                        Command::Projects { reply } => {
                            let _ = reply.send(Ok(vec![crate::control::ProjectSummary {
                                id: 1,
                                name: "kumu".into(),
                                path: "/tmp/kumu".into(),
                                selected: true,
                            }]));
                        }
                        Command::NewTerminal { reply, .. } => {
                            let _ = reply.send(Ok(summary(2)));
                        }
                        _ => {}
                    }
                }
            });
        });
        start(tx, 0, "dev".into()).expect("bridge starts")
    }

    fn call(url: &str, body: Value) -> Value {
        let (mut socket, _) = connect(url).expect("connect");
        socket
            .send(Message::Text(body.to_string().into()))
            .expect("send");
        loop {
            match socket.read().expect("read") {
                Message::Text(text) => {
                    return serde_json::from_str(text.as_str()).expect("json response");
                }
                Message::Close(_) => panic!("closed before reply"),
                _ => {}
            }
        }
    }

    #[test]
    fn serves_rpc_over_a_tokened_websocket() {
        let port = fake_host();
        let url = format!("ws://127.0.0.1:{port}/?token=dev");

        let info = call(
            &url,
            json!({"jsonrpc":"2.0","id":1,"method":"host.info","params":{}}),
        );
        assert_eq!(info["result"]["name"], "Kumu");
        assert_eq!(info["result"]["protocolVersion"], PROTOCOL_VERSION);

        let list = call(
            &url,
            json!({"jsonrpc":"2.0","id":2,"method":"pane.list","params":{}}),
        );
        assert_eq!(list["result"]["panes"][0]["id"], 1);
        assert_eq!(list["result"]["panes"][0]["state"], "waiting");

        let keyed = call(
            &url,
            json!({"jsonrpc":"2.0","id":3,"method":"pane.key","params":{"pane":1,"key":"ctrl-c"}}),
        );
        assert_eq!(keyed["result"]["id"], 1);

        let read = call(
            &url,
            json!({"jsonrpc":"2.0","id":4,"method":"pane.read","params":{"pane":1,"history":20}}),
        );
        assert_eq!(read["result"]["text"], "hello");

        let projects = call(
            &url,
            json!({"jsonrpc":"2.0","id":5,"method":"project.list","params":{}}),
        );
        assert_eq!(projects["result"]["projects"][0]["name"], "kumu");

        let created = call(
            &url,
            json!({"jsonrpc":"2.0","id":6,"method":"pane.new","params":{"project":1}}),
        );
        assert_eq!(created["result"]["id"], 2);
    }

    #[test]
    fn rejects_a_connection_without_or_with_a_wrong_token() {
        let port = fake_host();
        assert!(connect(format!("ws://127.0.0.1:{port}/").as_str()).is_err());
        assert!(connect(format!("ws://127.0.0.1:{port}/?token=wrong").as_str()).is_err());
    }

    #[test]
    fn accepts_a_bearer_header_without_a_query_token() {
        use tungstenite::client::IntoClientRequest;
        use tungstenite::http::header::AUTHORIZATION;

        let port = fake_host();
        let url = format!("ws://127.0.0.1:{port}/");
        let mut request = url.into_client_request().expect("request");
        request
            .headers_mut()
            .insert(AUTHORIZATION, "Bearer dev".parse().expect("header"));
        let (mut socket, _) = connect(request).expect("header auth");
        socket
            .send(Message::Text(
                json!({"jsonrpc":"2.0","id":1,"method":"pane.list","params":{}})
                    .to_string()
                    .into(),
            ))
            .expect("send");
        match socket.read().expect("read") {
            Message::Text(text) => {
                let value: Value = serde_json::from_str(text.as_str()).expect("json");
                assert_eq!(value["result"]["panes"][0]["id"], 1);
            }
            other => panic!("unexpected message: {other:?}"),
        }
    }

    #[test]
    fn token_comparison_is_exact() {
        assert!(constant_time_eq(b"dev", b"dev"));
        assert!(!constant_time_eq(b"dev", b"dev "));
        assert!(!constant_time_eq(b"dev", b"de"));
        assert!(!constant_time_eq(b"dev", b"DEV"));
    }

    #[test]
    fn streams_pty_snapshot_live_output_and_input_frames() {
        let port = fake_host();
        let url = format!("ws://127.0.0.1:{port}/?token=dev");
        let (mut socket, _) = connect(&url).expect("connect");

        socket
            .send(Message::Text(
                json!({"jsonrpc":"2.0","id":10,"method":"pane.attach","params":{"pane":1}})
                    .to_string()
                    .into(),
            ))
            .expect("attach send");

        let reply: Value = match socket.read().expect("attach reply") {
            Message::Text(text) => serde_json::from_str(text.as_str()).expect("json"),
            other => panic!("expected text reply, got {other:?}"),
        };
        assert_eq!(reply["result"]["cols"], 120);
        assert_eq!(reply["result"]["rows"], 38);

        let snap = match socket.read().expect("snapshot frame") {
            Message::Binary(bytes) => bytes,
            other => panic!("expected snapshot binary frame, got {other:?}"),
        };
        let (kind, pane_id, payload) = decode_binary_frame(&snap).expect("decode snapshot");
        assert_eq!(kind, FRAME_SNAPSHOT);
        assert_eq!(pane_id, 1);
        assert_eq!(payload, b"\x1b[2Jinit");

        let live = match socket.read().expect("live output frame") {
            Message::Binary(bytes) => bytes,
            other => panic!("expected output binary frame, got {other:?}"),
        };
        let (kind, pane_id, payload) = decode_binary_frame(&live).expect("decode output");
        assert_eq!(kind, FRAME_OUTPUT);
        assert_eq!(pane_id, 1);
        assert_eq!(payload, b"\x1b[32mlive\x1b[0m");

        // Client sends raw input bytes back to the pane.
        let input = encode_binary_frame(FRAME_INPUT, 1, b"y\r");
        socket
            .send(Message::Binary(input.into()))
            .expect("send input");

        // Resize to mobile viewport dimensions.
        socket
            .send(Message::Text(
                json!({"jsonrpc":"2.0","id":105,"method":"pane.resize","params":{"pane":1,"cols":58,"rows":36}})
                    .to_string()
                    .into(),
            ))
            .expect("resize send");
        let resize_reply: Value = match socket.read().expect("resize reply") {
            Message::Text(text) => serde_json::from_str(text.as_str()).expect("json"),
            other => panic!("expected resize reply, got {other:?}"),
        };
        assert_eq!(resize_reply["result"]["cols"], 58);
        assert_eq!(resize_reply["result"]["rows"], 36);

        // Detach cleanly (restores desktop dimensions).
        socket
            .send(Message::Text(
                json!({"jsonrpc":"2.0","id":11,"method":"pane.detach","params":{"pane":1}})
                    .to_string()
                    .into(),
            ))
            .expect("detach send");
        let detach: Value = match socket.read().expect("detach reply") {
            Message::Text(text) => serde_json::from_str(text.as_str()).expect("json"),
            other => panic!("expected detach reply, got {other:?}"),
        };
        assert_eq!(detach["result"]["detached"], true);
    }

    #[test]
    fn generates_pairing_url_and_qr_svg() {
        let token = generate_token();
        assert_eq!(token.len(), 32);
        let url = connect_url("100.64.1.2", 9876, &token);
        assert_eq!(url, format!("kumu://connect?h=100.64.1.2&p=9876&t={token}"));
        let svg = qr_svg(&url).expect("qr svg");
        assert!(svg.contains("<svg"));
        assert!(svg.contains("</svg>"));
    }
}

mod artifacts;
mod git;
pub mod keychain;
pub mod relay;
pub mod sleep;

use std::collections::HashMap;
use std::io::{ErrorKind, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, RwLock, mpsc};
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
/// Handshake / initial HTTP head timeout so slowloris connections cannot occupy slots.
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(4);
/// Maximum bytes peeked to classify HTTP vs WebSocket on the shared port.
const PEEK_HEAD_LIMIT: usize = 8 * 1024;
/// Allows large Markdown artifacts and unified diffs (capped at 1.2 MB raw)
/// plus JSON escaping and envelope overhead.
const MAX_MESSAGE_BYTES: usize = 2 * 1024 * 1024;
/// Bounded queue for async I/O RPC jobs (artifact.* / git.*) per client.
const ASYNC_RPC_QUEUE_CAPACITY: usize = 32;
/// An idle unattached phone connection is dropped rather than held forever.
const IDLE_TIMEOUT: Duration = Duration::from_secs(600);
/// Interval before sending a WebSocket Ping to a quiet direct-LAN client with
/// attached panes, probing for half-open sockets after phone lock/network drop.
const LAN_PING_INTERVAL: Duration = Duration::from_secs(20);
/// Direct-LAN connection with attached panes is dropped if no inbound frame
/// (including Pong) arrives within this window.
const LAN_DEAD_TIMEOUT: Duration = Duration::from_secs(45);
/// Proxied (Relay) connection with attached panes is dropped if no inbound
/// client message arrives within this window (the iOS client polls every 5–8s
/// while in the foreground; WS Ping is answered locally by the relay bridge).
/// Closing the socket ensures the mobile client detects the disconnect and
/// re-attaches cleanly when returning to the foreground.
const PROXIED_ATTACHED_IDLE_TIMEOUT: Duration = Duration::from_secs(90);

#[derive(Clone, Copy)]
struct KeepalivePolicy {
    idle_timeout: Duration,
    lan_ping_interval: Duration,
    lan_dead_timeout: Duration,
    proxied_attached_idle_timeout: Duration,
}

impl KeepalivePolicy {
    const DEFAULT: Self = Self {
        idle_timeout: IDLE_TIMEOUT,
        lan_ping_interval: LAN_PING_INTERVAL,
        lan_dead_timeout: LAN_DEAD_TIMEOUT,
        proxied_attached_idle_timeout: PROXIED_ATTACHED_IDLE_TIMEOUT,
    };
}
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

struct AuthState {
    lan_token: String,
    public_token: String,
    generation: u64,
}

#[derive(Clone)]
struct SharedAuth(Arc<RwLock<AuthState>>);

impl SharedAuth {
    fn new(lan_token: String, public_token: String) -> Self {
        Self(Arc::new(RwLock::new(AuthState {
            lan_token,
            public_token,
            generation: 1,
        })))
    }

    fn lan_token(&self) -> String {
        self.0
            .read()
            .map(|g| g.lan_token.clone())
            .unwrap_or_default()
    }

    fn public_token(&self) -> String {
        self.0
            .read()
            .map(|g| g.public_token.clone())
            .unwrap_or_default()
    }

    fn generation(&self) -> u64 {
        self.0.read().map(|g| g.generation).unwrap_or(0)
    }

    fn rotate(&self, lan_token: String, public_token: String) {
        if let Ok(mut guard) = self.0.write() {
            guard.lan_token = lan_token;
            guard.public_token = public_token;
            guard.generation = guard.generation.wrapping_add(1);
        }
    }
}

/// Live handle for a running remote WebSocket + HTTP bridge. Dropping or calling
/// [`RemoteHandle::stop`] closes the listener and drops active client sessions.
pub struct RemoteHandle {
    port: u16,
    auth: SharedAuth,
    bind_all: bool,
    stop: Arc<AtomicBool>,
    active: Arc<AtomicUsize>,
    sleep_assertion: Option<sleep::SleepAssertion>,
}

impl RemoteHandle {
    pub fn port(&self) -> u16 {
        self.port
    }

    pub fn lan_token(&self) -> String {
        self.auth.lan_token()
    }

    pub fn public_token(&self) -> String {
        self.auth.public_token()
    }

    pub fn rotate_tokens(&self, lan_token: String, public_token: String) {
        self.auth.rotate(lan_token, public_token);
    }

    pub fn set_prevent_sleep(&mut self, enable: bool) {
        if enable {
            if self.sleep_assertion.is_none() {
                self.sleep_assertion = Some(sleep::SleepAssertion::acquire(
                    "Kumu mobile remote bridge is active",
                ));
            }
        } else {
            self.sleep_assertion = None;
        }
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
        self.sleep_assertion = None;
    }
}

/// One reachable IPv4 address offered in the desktop QR pairing dialog.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NetworkAddress {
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

/// Build the deep link encoded into the pairing QR code (LAN-only form).
pub fn connect_url(host: &str, port: u16, token: &str) -> String {
    format!("kumu://connect?h={host}&p={port}&t={token}")
}

/// Build a pairing deep link that can carry both a LAN endpoint (`h`/`p`/`t`)
/// and a public remote endpoint (`r`/`rt`), or either one alone.
pub fn connect_url_with_remote(
    lan_host: Option<&str>,
    lan_port: Option<u16>,
    lan_token: Option<&str>,
    remote_url: Option<&str>,
    remote_token: Option<&str>,
) -> String {
    let mut parts = Vec::new();
    if let (Some(h), Some(p), Some(t)) = (lan_host, lan_port, lan_token)
        && !h.trim().is_empty()
        && p > 0
        && !t.is_empty()
    {
        parts.push(format!("h={}", percent_encode_query(h.trim())));
        parts.push(format!("p={p}"));
        parts.push(format!("t={}", percent_encode_query(t)));
    }
    if let (Some(r), Some(rt)) = (remote_url, remote_token)
        && !r.trim().is_empty()
        && !rt.is_empty()
    {
        parts.push(format!("r={}", percent_encode_query(r.trim())));
        parts.push(format!("rt={}", percent_encode_query(rt)));
    }
    format!("kumu://connect?{}", parts.join("&"))
}

fn percent_encode_query(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for byte in input.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(byte as char);
        } else {
            use std::fmt::Write as _;
            let _ = write!(&mut out, "%{byte:02X}");
        }
    }
    out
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

/// Discover reachable private IPv4 addresses on this machine (LAN and loopback),
/// prioritizing physical Ethernet/Wi-Fi interfaces (`en0`, `en*`) over virtual adapters.
pub fn detect_addresses() -> Vec<NetworkAddress> {
    let mut primary_en = Vec::new();
    let mut other_en = Vec::new();
    let mut fallback_lan = Vec::new();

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
                if ip.is_loopback() || ip.is_link_local() || ip.is_unspecified() || !ip.is_private()
                {
                    continue;
                }
                let if_name = if !ifa.ifa_name.is_null() {
                    std::ffi::CStr::from_ptr(ifa.ifa_name)
                        .to_str()
                        .unwrap_or("")
                } else {
                    ""
                };
                if is_virtual_interface(if_name) {
                    continue;
                }
                let ip_str = ip.to_string();
                let seen = primary_en
                    .iter()
                    .chain(other_en.iter())
                    .chain(fallback_lan.iter())
                    .any(|a: &NetworkAddress| a.host == ip_str);
                if seen {
                    continue;
                }
                let entry = NetworkAddress {
                    host: ip_str,
                    is_loopback: false,
                };
                if if_name == "en0" {
                    primary_en.push(entry);
                } else if if_name.starts_with("en") {
                    other_en.push(entry);
                } else {
                    fallback_lan.push(entry);
                }
            }
            libc::freeifaddrs(addrs);
        }
    }

    let mut result = Vec::new();
    result.extend(primary_en);
    result.extend(other_en);
    result.extend(fallback_lan);
    result.push(NetworkAddress {
        host: "127.0.0.1".into(),
        is_loopback: true,
    });
    result
}

#[cfg(target_os = "macos")]
fn is_virtual_interface(name: &str) -> bool {
    const IGNORED_PREFIXES: &[&str] = &[
        "lo", "utun", "awdl", "llw", "bridge", "anpi", "ap", "gif", "stf", "vmnet", "vmenet",
        "feth",
    ];
    IGNORED_PREFIXES
        .iter()
        .any(|prefix| name.starts_with(prefix))
}

/// Bind the bridge on `0.0.0.0` (when `bind_all`) or `127.0.0.1` and return a
/// stoppable [`RemoteHandle`]. Uses the same token for LAN and public requests.
pub fn start_with_bind(
    commands: UnboundedSender<Command>,
    bind_all: bool,
    port: u16,
    token: String,
) -> std::io::Result<RemoteHandle> {
    start_with_tokens(commands, bind_all, port, token.clone(), token, false)
}

/// Bind the bridge with separate LAN and public tokens plus optional idle-sleep
/// prevention.
pub fn start_with_tokens(
    commands: UnboundedSender<Command>,
    bind_all: bool,
    port: u16,
    lan_token: String,
    public_token: String,
    prevent_sleep: bool,
) -> std::io::Result<RemoteHandle> {
    start_with_store(
        commands,
        bind_all,
        port,
        lan_token,
        public_token,
        prevent_sleep,
        kumu_core::artifacts::store_root(),
    )
}

fn start_with_store(
    commands: UnboundedSender<Command>,
    bind_all: bool,
    port: u16,
    lan_token: String,
    public_token: String,
    prevent_sleep: bool,
    store_root: PathBuf,
) -> std::io::Result<RemoteHandle> {
    start_with_store_and_policy(
        commands,
        bind_all,
        port,
        lan_token,
        public_token,
        prevent_sleep,
        store_root,
        KeepalivePolicy::DEFAULT,
    )
}

#[allow(clippy::too_many_arguments)]
fn start_with_store_and_policy(
    commands: UnboundedSender<Command>,
    bind_all: bool,
    port: u16,
    lan_token: String,
    public_token: String,
    prevent_sleep: bool,
    store_root: PathBuf,
    policy: KeepalivePolicy,
) -> std::io::Result<RemoteHandle> {
    if lan_token.is_empty() || public_token.is_empty() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "non-empty remote tokens are required",
        ));
    }
    let bind_ip = if bind_all { "0.0.0.0" } else { "127.0.0.1" };
    let listener = TcpListener::bind((bind_ip, port))?;
    let port = listener.local_addr()?.port();
    let active = Arc::new(AtomicUsize::new(0));
    let stop = Arc::new(AtomicBool::new(false));
    let auth = SharedAuth::new(lan_token, public_token);
    let registry = Arc::new(Mutex::new(artifacts::ArtifactRegistry::default()));
    let next_owner = Arc::new(AtomicU64::new(1));

    let thread_active = Arc::clone(&active);
    let thread_stop = Arc::clone(&stop);
    let thread_auth = auth.clone();
    let thread_registry = Arc::clone(&registry);
    let thread_next_owner = Arc::clone(&next_owner);
    let store_root = Arc::new(store_root);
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
                let client_auth = thread_auth.clone();
                let client_stop = Arc::clone(&thread_stop);
                let client_store = Arc::clone(&store_root);
                let client_registry = Arc::clone(&thread_registry);
                let owner_id = thread_next_owner.fetch_add(1, Ordering::Relaxed);
                let _ = std::thread::Builder::new()
                    .name("kumu-remote-client".into())
                    .spawn(move || {
                        let _guard = guard;
                        handle_tcp_connection(
                            stream,
                            port,
                            owner_id,
                            commands,
                            client_auth,
                            client_stop,
                            client_store,
                            client_registry,
                            policy,
                        );
                    });
            }
        })?;
    let sleep_assertion = prevent_sleep
        .then(|| sleep::SleepAssertion::acquire("Kumu mobile remote bridge is active"));
    Ok(RemoteHandle {
        port,
        auth,
        bind_all,
        stop,
        active,
        sleep_assertion,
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
    project: i64,
    stop: Arc<AtomicBool>,
    lease: kumu_core::term::PtyLease,
    cols: u16,
    rows: u16,
}

struct AsyncRpcJob {
    id: u64,
    method: String,
    params: Value,
}

fn is_async_io_method(method: &str) -> bool {
    matches!(
        method,
        "artifact.list"
            | "artifact.get"
            | "artifact.open"
            | "artifact.close"
            | "git.changes"
            | "git.diff"
            | "git.log"
            | "git.commitDiff"
    )
}

pub(super) fn resolve_project_path(
    commands: &UnboundedSender<Command>,
    project_id: i64,
) -> Result<PathBuf, ControlError> {
    let (reply_tx, reply_rx) = mpsc::channel();
    commands
        .unbounded_send(Command::Projects { reply: reply_tx })
        .map_err(|_| ControlError::new("unavailable", "control loop closed"))?;
    let projects = reply_rx
        .recv_timeout(COMMAND_TIMEOUT)
        .map_err(|_| ControlError::new("timeout", "project lookup timed out"))??;
    projects
        .into_iter()
        .find(|p| p.id == project_id)
        .map(|p| PathBuf::from(p.path))
        .ok_or_else(|| ControlError::new("notFound", format!("project {project_id} not found")))
}

enum IncomingRoute {
    WebSocket,
    Health,
    Artifact { handle_id: String, prefix: String },
    NotFound,
}

fn peek_http_head(stream: &TcpStream) -> Option<String> {
    let mut buf = vec![0u8; PEEK_HEAD_LIMIT];
    let deadline = Instant::now() + HANDSHAKE_TIMEOUT;
    loop {
        match stream.peek(&mut buf) {
            Ok(0) => return None,
            Ok(n) => {
                let slice = &buf[..n];
                if slice.windows(4).any(|w| w == b"\r\n\r\n") || n == PEEK_HEAD_LIMIT {
                    return Some(String::from_utf8_lossy(slice).into_owned());
                }
                if Instant::now() >= deadline {
                    return None;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            Err(err) if matches!(err.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
                if Instant::now() >= deadline {
                    return None;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            Err(_) => return None,
        }
    }
}

fn classify_http_head(head: &str) -> IncomingRoute {
    let Some(first_line) = head.lines().next() else {
        return IncomingRoute::NotFound;
    };
    let mut parts = first_line.split_whitespace();
    let (Some(method), Some(target)) = (parts.next(), parts.next()) else {
        return IncomingRoute::NotFound;
    };
    let is_upgrade_ws = head.lines().skip(1).any(|line| {
        line.split_once(':').is_some_and(|(name, value)| {
            name.trim().eq_ignore_ascii_case("upgrade")
                && value.trim().eq_ignore_ascii_case("websocket")
        })
    });
    if is_upgrade_ws {
        return IncomingRoute::WebSocket;
    }
    let path = target.split(['?', '#']).next().unwrap_or(target);
    if matches!(method, "GET" | "HEAD") && path == "/health" {
        return IncomingRoute::Health;
    }
    if matches!(method, "GET" | "HEAD")
        && let Some(rest) = path.strip_prefix("/artifacts/")
    {
        let handle_id = rest.split('/').next().unwrap_or("");
        if !handle_id.is_empty() {
            return IncomingRoute::Artifact {
                handle_id: handle_id.to_owned(),
                prefix: format!("/artifacts/{handle_id}"),
            };
        }
    }
    if matches!(method, "GET" | "HEAD")
        && let Some(after_d) = path.strip_prefix("/d/")
        && let Some((device_id, rest)) = after_d.split_once("/artifacts/")
        && !device_id.is_empty()
        && device_id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        let handle_id = rest.split('/').next().unwrap_or("");
        if !handle_id.is_empty() {
            return IncomingRoute::Artifact {
                handle_id: handle_id.to_owned(),
                prefix: format!("/d/{device_id}/artifacts/{handle_id}"),
            };
        }
    }
    IncomingRoute::NotFound
}

fn write_simple_http(stream: &mut TcpStream, status_line: &str, body: &[u8]) {
    let header = if body.is_empty() {
        format!("HTTP/1.1 {status_line}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
    } else {
        format!(
            "HTTP/1.1 {status_line}\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        )
    };
    let _ = stream.write_all(header.as_bytes());
    if !body.is_empty() {
        let _ = stream.write_all(body);
    }
    let _ = stream.flush();
}

#[allow(clippy::too_many_arguments)]
fn handle_tcp_connection(
    mut stream: TcpStream,
    server_port: u16,
    owner_id: u64,
    commands: UnboundedSender<Command>,
    auth: SharedAuth,
    server_stop: Arc<AtomicBool>,
    store_root: Arc<PathBuf>,
    registry: Arc<Mutex<artifacts::ArtifactRegistry>>,
    policy: KeepalivePolicy,
) {
    let _ = stream.set_read_timeout(Some(HANDSHAKE_TIMEOUT));
    let _ = stream.set_write_timeout(Some(WRITE_TIMEOUT));

    let Some(head) = peek_http_head(&stream) else {
        return;
    };
    match classify_http_head(&head) {
        IncomingRoute::WebSocket => serve_websocket(
            stream,
            server_port,
            owner_id,
            commands,
            auth,
            server_stop,
            store_root,
            registry,
            policy,
        ),
        IncomingRoute::Health => {
            let mut drain = [0u8; 1024];
            let _ = stream.read(&mut drain);
            write_simple_http(&mut stream, "204 No Content", b"");
        }
        IncomingRoute::Artifact { handle_id, prefix } => {
            let entry = registry.lock().ok().and_then(|guard| guard.get(&handle_id));
            if let Some(entry) = entry {
                kumu_core::artifacts::serve_prefixed_http(
                    stream,
                    &entry.root,
                    &prefix,
                    artifacts::ARTIFACT_COOKIE_NAME,
                    &entry.cookie_token,
                );
            } else {
                let mut drain = [0u8; 1024];
                let _ = stream.read(&mut drain);
                write_simple_http(&mut stream, "404 Not Found", b"not found");
            }
        }
        IncomingRoute::NotFound => {
            let mut drain = [0u8; 1024];
            let _ = stream.read(&mut drain);
            write_simple_http(&mut stream, "404 Not Found", b"not found");
        }
    }
}

// `tungstenite` fixes the handshake callback's error type to `ErrorResponse`,
// which is large; boxing it is not possible without changing the API.
#[allow(clippy::result_large_err, clippy::too_many_arguments)]
fn serve_websocket(
    stream: TcpStream,
    server_port: u16,
    owner_id: u64,
    commands: UnboundedSender<Command>,
    auth: SharedAuth,
    server_stop: Arc<AtomicBool>,
    store_root: Arc<PathBuf>,
    registry: Arc<Mutex<artifacts::ArtifactRegistry>>,
    policy: KeepalivePolicy,
) {
    let session_generation = auth.generation();
    let is_proxied = Arc::new(AtomicBool::new(false));
    let is_proxied_https = Arc::new(AtomicBool::new(false));
    let handshake_auth = auth.clone();
    let handshake_proxied = Arc::clone(&is_proxied);
    let handshake_https = Arc::clone(&is_proxied_https);
    let callback = move |request: &Request, response: Response| {
        let proxied = is_proxied_request(request);
        if proxied {
            handshake_proxied.store(true, Ordering::Release);
        }
        if is_https_request(request) {
            handshake_https.store(true, Ordering::Release);
        }
        if authorized(request, &handshake_auth, proxied) {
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
    let proxied = is_proxied.load(Ordering::Acquire);
    let _ = socket.get_mut().set_read_timeout(Some(POLL_SLICE));
    let _ = socket.get_mut().set_write_timeout(Some(WRITE_TIMEOUT));
    let (out_tx, out_rx) = mpsc::sync_channel::<Message>(OUTGOING_QUEUE_CAPACITY);
    let client_abort = Arc::new(AtomicBool::new(false));
    if let Ok(mut guard) = registry.lock() {
        guard.register_owner(owner_id);
    }
    let mut attached: HashMap<u64, AttachedSession> = HashMap::new();
    let mut last_inbound_at = Instant::now();
    let mut last_client_msg_at = Instant::now();
    let mut last_ping_sent_at: Option<Instant> = None;

    // Dedicated per-client worker thread for disk/git I/O RPCs so slow
    // operations never stall the WebSocket pump or overflow PTY output frames.
    let (job_tx, job_rx) = mpsc::sync_channel::<AsyncRpcJob>(ASYNC_RPC_QUEUE_CAPACITY);
    {
        let worker_commands = commands.clone();
        let worker_out = out_tx.clone();
        let worker_abort = Arc::clone(&client_abort);
        let worker_stop = Arc::clone(&server_stop);
        let worker_store = Arc::clone(&store_root);
        let worker_registry = Arc::clone(&registry);
        let worker_https = is_proxied_https.load(Ordering::Acquire);
        let _ = std::thread::Builder::new()
            .name("kumu-remote-io".into())
            .spawn(move || {
                while let Ok(job) = job_rx.recv() {
                    if worker_stop.load(Ordering::Acquire) || worker_abort.load(Ordering::Acquire) {
                        break;
                    }
                    let result = dispatch_async_io(
                        &worker_commands,
                        &worker_store,
                        server_port,
                        worker_https,
                        owner_id,
                        &worker_registry,
                        &job.method,
                        job.params,
                    );
                    let reply = format_response(job.id, result);
                    if worker_out.send(Message::Text(reply.into())).is_err() {
                        break;
                    }
                }
            });
    }

    loop {
        if server_stop.load(Ordering::Acquire)
            || client_abort.load(Ordering::Acquire)
            || auth.generation() != session_generation
        {
            let _ = socket.close(None);
            break;
        }
        while let Ok(msg) = out_rx.try_recv() {
            if socket.send(msg).is_err() {
                drop(job_tx);
                if let Ok(mut guard) = registry.lock() {
                    guard.close_owner(owner_id);
                }
                detach_all(&mut attached);
                return;
            }
        }

        match socket.read() {
            Ok(Message::Text(text)) => {
                let now = Instant::now();
                last_inbound_at = now;
                last_client_msg_at = now;
                last_ping_sent_at = None;
                if let Some(reply) = handle(
                    &commands,
                    text.as_str(),
                    &out_tx,
                    &job_tx,
                    &client_abort,
                    &mut attached,
                ) && socket.send(Message::Text(reply.into())).is_err()
                {
                    break;
                }
            }
            Ok(Message::Binary(bytes)) => {
                let now = Instant::now();
                last_inbound_at = now;
                last_client_msg_at = now;
                last_ping_sent_at = None;
                handle_binary(&commands, bytes.as_ref(), &attached);
            }
            Ok(Message::Ping(payload)) => {
                last_inbound_at = Instant::now();
                last_ping_sent_at = None;
                if socket.send(Message::Pong(payload)).is_err() {
                    break;
                }
            }
            Ok(Message::Pong(_)) => {
                last_inbound_at = Instant::now();
                last_ping_sent_at = None;
            }
            Ok(Message::Close(_)) => break,
            Ok(_) => {}
            Err(tungstenite::Error::Io(ref err))
                if matches!(err.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) =>
            {
                if !attached.is_empty() {
                    if !proxied {
                        if last_inbound_at.elapsed() >= policy.lan_dead_timeout {
                            break;
                        }
                        if last_inbound_at.elapsed() >= policy.lan_ping_interval
                            && last_ping_sent_at
                                .is_none_or(|sent| sent.elapsed() >= policy.lan_ping_interval)
                        {
                            if socket.send(Message::Ping(Vec::new().into())).is_err() {
                                break;
                            }
                            last_ping_sent_at = Some(Instant::now());
                        }
                    } else if last_client_msg_at.elapsed() >= policy.proxied_attached_idle_timeout {
                        // Through Relay, local WS Ping is answered by the local
                        // relay bridge rather than the phone. Close the session
                        // after prolonged client silence so desktop recovers
                        // and the phone auto-reattaches on foreground resume.
                        let _ = socket.close(None);
                        break;
                    }
                } else if last_inbound_at.elapsed() >= policy.idle_timeout {
                    break;
                }
            }
            Err(_) => break,
        }
    }
    drop(job_tx);
    if let Ok(mut guard) = registry.lock() {
        guard.close_owner(owner_id);
    }
    detach_all(&mut attached);
}

#[allow(clippy::too_many_arguments)]
fn dispatch_async_io(
    commands: &UnboundedSender<Command>,
    store_root: &Path,
    server_port: u16,
    is_proxied_https: bool,
    owner_id: u64,
    registry: &Arc<Mutex<artifacts::ArtifactRegistry>>,
    method: &str,
    params: Value,
) -> Result<Value, ControlError> {
    match method {
        "artifact.list" => artifacts::handle_list(commands, store_root, params),
        "artifact.get" => artifacts::handle_get(store_root, params),
        "artifact.open" => artifacts::handle_open(
            store_root,
            server_port,
            is_proxied_https,
            owner_id,
            registry,
            params,
        ),
        "artifact.close" => artifacts::handle_close(owner_id, registry, params),
        "git.changes" => git::handle_changes(commands, params),
        "git.diff" => git::handle_diff(commands, params),
        "git.log" => git::handle_log(commands, params),
        "git.commitDiff" => git::handle_commit_diff(commands, params),
        other => Err(ControlError::new(
            "badRequest",
            format!("unknown method '{other}'"),
        )),
    }
}

fn format_response(id: u64, result: Result<Value, ControlError>) -> String {
    let response = match result {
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
    serialize(response)
}

fn detach_session(session: AttachedSession) {
    session.stop.store(true, Ordering::Relaxed);
    drop(session.lease);
}

fn detach_all(attached: &mut HashMap<u64, AttachedSession>) {
    for (_, session) in attached.drain() {
        detach_session(session);
    }
}

fn reclaim_remote_viewport_for_target(
    attached: &HashMap<u64, AttachedSession>,
    target: &PaneTarget,
) {
    if let PaneTarget::Id(pane_id) = target
        && let Some(session) = attached.get(pane_id)
    {
        session
            .lease
            .reclaim_remote_viewport(session.cols, session.rows);
    }
}

fn handle_binary(
    commands: &UnboundedSender<Command>,
    bytes: &[u8],
    attached: &HashMap<u64, AttachedSession>,
) {
    let Some((kind, pane_id, payload)) = decode_binary_frame(bytes) else {
        return;
    };
    if kind != FRAME_INPUT || payload.is_empty() {
        return;
    }
    if let Some(session) = attached.get(&pane_id) {
        session
            .lease
            .reclaim_remote_viewport(session.cols, session.rows);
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

fn is_proxied_request(request: &Request) -> bool {
    let headers = request.headers();
    headers.contains_key("x-forwarded-for") || headers.contains_key("x-forwarded-proto")
}

fn is_https_request(request: &Request) -> bool {
    request
        .headers()
        .get("x-forwarded-proto")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.eq_ignore_ascii_case("https"))
}

fn authorized(request: &Request, auth: &SharedAuth, proxied: bool) -> bool {
    let expected = if proxied {
        auth.public_token()
    } else {
        auth.lan_token()
    };
    if expected.is_empty() {
        return false;
    }
    let bearer = format!("Bearer {expected}");
    let header_ok = request
        .headers()
        .get("authorization")
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| constant_time_eq(value.as_bytes(), bearer.as_bytes()));
    if header_ok {
        return true;
    }
    // Never accept query-string tokens on proxied/public traffic so tokens do
    // not leak into reverse-proxy / CDN access logs.
    if proxied {
        return false;
    }
    request.uri().query().is_some_and(|query| {
        query.split('&').any(|pair| {
            pair.strip_prefix("token=")
                .is_some_and(|value| constant_time_eq(value.as_bytes(), expected.as_bytes()))
        })
    })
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
    job_tx: &mpsc::SyncSender<AsyncRpcJob>,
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
    if is_async_io_method(&request.method) {
        let job = AsyncRpcJob {
            id,
            method: request.method,
            params: request.params,
        };
        if job_tx.try_send(job).is_err() {
            return Some(format_response(
                id,
                Err(ControlError::new("busy", "too many concurrent requests")),
            ));
        }
        return None;
    }
    let result = dispatch(
        commands,
        &request.method,
        request.params,
        out_tx,
        client_abort,
        attached,
    );
    Some(format_response(id, result))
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
    // Remote-only: project removal belongs to the authenticated mobile client,
    // not to the local Unix-socket CLI used by agents, so it deliberately stays
    // out of kumu_protocol::Request.
    if method == "project.remove" {
        let project = params
            .get("project")
            .and_then(Value::as_i64)
            .ok_or_else(|| ControlError::new("badRequest", "missing 'project' parameter"))?;
        let (reply_tx, reply_rx) = mpsc::channel();
        commands
            .unbounded_send(Command::RemoveProject {
                project,
                reply: reply_tx,
            })
            .map_err(|_| ControlError::new("unavailable", "control loop closed"))?;
        let removed = reply_rx
            .recv_timeout(COMMAND_TIMEOUT)
            .map_err(|_| ControlError::new("timeout", "project.remove timed out"))??;
        let stale_panes: Vec<u64> = attached
            .iter()
            .filter(|(_, session)| removed.removed_projects.contains(&session.project))
            .map(|(pane_id, _)| *pane_id)
            .collect();
        for pane_id in stale_panes {
            if let Some(session) = attached.remove(&pane_id) {
                detach_session(session);
            }
        }
        return serde_json::to_value(removed)
            .map_err(|error| ControlError::new("internal", error.to_string()));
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
                detach_session(session);
            }
        } else {
            detach_all(attached);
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
            reclaim_remote_viewport_for_target(attached, &pane);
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
            reclaim_remote_viewport_for_target(attached, &pane);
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
        kumu_protocol::Request::Close {
            pane,
            from,
            allow_self,
        } => {
            let result = crate::control::ask(
                commands,
                kumu_protocol::Request::Close {
                    pane,
                    from,
                    allow_self,
                },
            )?;
            if let Some(pane_id) = result.get("pane").and_then(Value::as_u64)
                && let Some(session) = attached.remove(&pane_id)
            {
                detach_session(session);
            }
            Ok(result)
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

    let is_attached = matches!(&target, PaneTarget::Id(pane_id) if attached.contains_key(pane_id));
    if !is_attached {
        return Err(ControlError::new(
            "notAttached",
            "pane is not attached on this connection",
        ));
    }

    let wait_redraw = params
        .get("waitRedraw")
        .and_then(Value::as_bool)
        .unwrap_or(false);

    let (reply_tx, reply_rx) = mpsc::channel();
    commands
        .unbounded_send(Command::Resize {
            target,
            cols,
            rows,
            wait_redraw,
            reply: reply_tx,
        })
        .map_err(|_| ControlError::new("unavailable", "control loop closed"))?;
    let resized = reply_rx
        .recv_timeout(COMMAND_TIMEOUT)
        .map_err(|_| ControlError::new("timeout", "resize timed out"))??;

    if let Some(session) = attached.get_mut(&resized.pane.id) {
        session.cols = resized.cols;
        session.rows = resized.rows;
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
    // Optional viewport so the initial snapshot already matches the phone grid.
    let size = match (
        params.get("cols").and_then(Value::as_u64),
        params.get("rows").and_then(Value::as_u64),
    ) {
        (Some(cols), Some(rows)) => {
            let cols = u16::try_from(cols)
                .map_err(|_| ControlError::new("badRequest", "invalid 'cols' parameter"))?;
            let rows = u16::try_from(rows)
                .map_err(|_| ControlError::new("badRequest", "invalid 'rows' parameter"))?;
            Some((cols, rows))
        }
        _ => None,
    };
    let (reply_tx, reply_rx) = mpsc::channel();
    commands
        .unbounded_send(Command::Attach {
            target,
            size,
            reply: reply_tx,
        })
        .map_err(|_| ControlError::new("unavailable", "control loop closed"))?;
    let AttachedPane {
        pane,
        cols,
        rows,
        initial_ansi,
        rx,
        lease,
        ..
    } = reply_rx
        .recv_timeout(COMMAND_TIMEOUT)
        .map_err(|_| ControlError::new("timeout", "attach timed out"))??;

    let pane_id = pane.id;
    let project = pane.project;
    let stop = Arc::new(AtomicBool::new(false));
    // Insert the new lease before dropping any replaced session on the same
    // connection so the subscriber count never dips to zero mid-resync.
    if let Some(old_session) = attached.insert(
        pane_id,
        AttachedSession {
            project,
            stop: Arc::clone(&stop),
            lease,
            cols,
            rows,
        },
    ) {
        detach_session(old_session);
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

    fn fake_host() -> RemoteHandle {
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
                        Command::Attach { size, reply, .. } => {
                            let (pty_tx, pty_rx) = mpsc::channel();
                            let _ = pty_tx.send(b"\x1b[32mlive\x1b[0m".to_vec());
                            let (cols, rows) = size.unwrap_or((120, 38));
                            assert_eq!((cols, rows), (52, 25), "attach viewport forwarded");
                            let _ = reply.send(Ok(AttachedPane {
                                pane: summary(1),
                                cols,
                                rows,
                                initial_ansi: b"\x1b[2Jinit".to_vec(),
                                rx: pty_rx,
                                lease: kumu_core::term::PtyLease::detached(),
                            }));
                        }
                        Command::Input { bytes, reply, .. } => {
                            assert_eq!(bytes, b"y\r");
                            let _ = reply.send(Ok(summary(1)));
                        }
                        Command::Resize {
                            cols, rows, reply, ..
                        } => {
                            let _ = reply.send(Ok(crate::control::ResizeResult {
                                pane: summary(1),
                                cols: cols.clamp(20, 300),
                                rows: rows.clamp(5, 120),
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
                        Command::Close { target, reply, .. } => {
                            let pane = match target {
                                PaneTarget::Id(id) => id,
                                PaneTarget::Name(_) => 1,
                            };
                            let _ =
                                reply.send(Ok(crate::control::CloseResult { pane, closed: true }));
                        }
                        Command::RemoveProject { project, reply } => {
                            let _ = if project == 1 {
                                reply.send(Ok(crate::control::RemoveProjectResult {
                                    project,
                                    removed_projects: vec![1, 2],
                                }))
                            } else {
                                reply.send(Err(ControlError::new(
                                    "unknownProject",
                                    format!("project {project} does not exist"),
                                )))
                            };
                        }
                        _ => {}
                    }
                }
            });
        });
        start_with_bind(tx, false, 0, "dev".into()).expect("bridge starts")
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
        let host = fake_host();
        let port = host.port();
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

        let removed = call(
            &url,
            json!({"jsonrpc":"2.0","id":7,"method":"project.remove","params":{"project":1}}),
        );
        assert_eq!(removed["result"]["project"], 1);
        assert_eq!(removed["result"]["removedProjects"], json!([1, 2]));

        let missing = call(
            &url,
            json!({"jsonrpc":"2.0","id":8,"method":"project.remove","params":{}}),
        );
        assert_eq!(missing["error"]["data"]["kind"], "badRequest");

        let unknown = call(
            &url,
            json!({"jsonrpc":"2.0","id":9,"method":"project.remove","params":{"project":99}}),
        );
        assert_eq!(unknown["error"]["data"]["kind"], "unknownProject");
        host.stop();
    }

    #[test]
    fn authenticates_via_bearer_and_rejects_bad_tokens() {
        use tungstenite::client::IntoClientRequest;
        use tungstenite::http::header::AUTHORIZATION;

        let host = fake_host();
        let port = host.port();
        assert!(connect(format!("ws://127.0.0.1:{port}/").as_str()).is_err());
        assert!(connect(format!("ws://127.0.0.1:{port}/?token=wrong").as_str()).is_err());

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
        host.stop();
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
        let host = fake_host();
        let port = host.port();
        let url = format!("ws://127.0.0.1:{port}/?token=dev");
        let (mut socket, _) = connect(&url).expect("connect");

        socket
            .send(Message::Text(
                json!({"jsonrpc":"2.0","id":10,"method":"pane.attach","params":{"pane":1,"cols":52,"rows":25}})
                    .to_string()
                    .into(),
            ))
            .expect("attach send");

        let reply: Value = match socket.read().expect("attach reply") {
            Message::Text(text) => serde_json::from_str(text.as_str()).expect("json"),
            other => panic!("expected text reply, got {other:?}"),
        };
        assert_eq!(reply["result"]["cols"], 52);
        assert_eq!(reply["result"]["rows"], 25);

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
        host.stop();
    }

    #[test]
    fn closing_a_pane_or_removing_its_project_detaches_the_stream() {
        let host = fake_host();
        let port = host.port();
        let url = format!("ws://127.0.0.1:{port}/?token=dev");
        let (mut socket, _) = connect(&url).expect("connect");

        let attach_and_drain = |socket: &mut tungstenite::WebSocket<
            tungstenite::stream::MaybeTlsStream<std::net::TcpStream>,
        >| {
            socket
                .send(Message::Text(
                    json!({"jsonrpc":"2.0","id":1,"method":"pane.attach","params":{"pane":1,"cols":52,"rows":25}})
                        .to_string()
                        .into(),
                ))
                .expect("attach send");
            match socket.read().expect("attach reply") {
                Message::Text(text) => {
                    let reply: Value = serde_json::from_str(text.as_str()).expect("json");
                    assert_eq!(reply["result"]["cols"], 52);
                }
                other => panic!("expected text reply, got {other:?}"),
            }
            assert!(matches!(socket.read(), Ok(Message::Binary(_))), "snapshot");
            assert!(
                matches!(socket.read(), Ok(Message::Binary(_))),
                "live frame"
            );
        };

        attach_and_drain(&mut socket);
        socket
            .send(Message::Text(
                json!({"jsonrpc":"2.0","id":2,"method":"pane.close","params":{"pane":1}})
                    .to_string()
                    .into(),
            ))
            .expect("close send");
        let closed: Value = match socket.read().expect("close reply") {
            Message::Text(text) => serde_json::from_str(text.as_str()).expect("json"),
            other => panic!("expected text reply, got {other:?}"),
        };
        assert_eq!(closed["result"]["closed"], true);

        socket
            .send(Message::Text(
                json!({"jsonrpc":"2.0","id":3,"method":"pane.resize","params":{"pane":1,"cols":58,"rows":36}})
                    .to_string()
                    .into(),
            ))
            .expect("resize send");
        let resize: Value = match socket.read().expect("resize reply") {
            Message::Text(text) => serde_json::from_str(text.as_str()).expect("json"),
            other => panic!("expected text reply, got {other:?}"),
        };
        assert_eq!(resize["error"]["data"]["kind"], "notAttached");

        attach_and_drain(&mut socket);
        socket
            .send(Message::Text(
                json!({"jsonrpc":"2.0","id":4,"method":"project.remove","params":{"project":1}})
                    .to_string()
                    .into(),
            ))
            .expect("remove send");
        let removed: Value = match socket.read().expect("remove reply") {
            Message::Text(text) => serde_json::from_str(text.as_str()).expect("json"),
            other => panic!("expected text reply, got {other:?}"),
        };
        assert_eq!(removed["result"]["removedProjects"], json!([1, 2]));

        socket
            .send(Message::Text(
                json!({"jsonrpc":"2.0","id":5,"method":"pane.resize","params":{"pane":1,"cols":58,"rows":36}})
                    .to_string()
                    .into(),
            ))
            .expect("resize send");
        let resize: Value = match socket.read().expect("resize reply") {
            Message::Text(text) => serde_json::from_str(text.as_str()).expect("json"),
            other => panic!("expected text reply, got {other:?}"),
        };
        assert_eq!(resize["error"]["data"]["kind"], "notAttached");
        host.stop();
    }

    #[test]
    fn serves_artifact_and_git_rpcs_with_isolation_and_path_guards() {
        use std::io::{BufRead, BufReader, Read, Write};
        use std::process::Command as ProcessCommand;

        let base = std::env::temp_dir().join(format!(
            "kumu-remote-phase1-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .subsec_nanos()
        ));
        let repo = base.join("repo");
        let store = base.join("artifacts");
        std::fs::create_dir_all(&repo).unwrap();
        std::fs::create_dir_all(&store).unwrap();

        let run_git = |args: &[&str]| {
            let status = ProcessCommand::new("git")
                .arg("-C")
                .arg(&repo)
                .args(args)
                .status()
                .expect("run git");
            assert!(status.success(), "git {args:?} failed");
        };
        run_git(&["init", "-q"]);
        run_git(&["config", "user.name", "Test"]);
        run_git(&["config", "user.email", "test@example.com"]);
        run_git(&["config", "commit.gpgsign", "false"]);
        std::fs::write(repo.join("hello.txt"), "line1\n").unwrap();
        run_git(&["add", "hello.txt"]);
        run_git(&["commit", "-q", "-m", "initial commit"]);
        std::fs::write(repo.join("hello.txt"), "line1\nline2\n").unwrap();
        std::fs::write(repo.join("new.txt"), "untracked\n").unwrap();

        // Publish two artifacts in the temp store: one for active session, one for another session.
        let repo_canon = std::fs::canonicalize(&repo).unwrap();
        let a1 = kumu_core::artifacts::publish(kumu_core::artifacts::PublishOptions {
            store: store.clone(),
            origin: kumu_core::artifacts::Origin::new(
                "claude",
                "sess-1",
                repo_canon.to_string_lossy().as_ref(),
            ),
            input: kumu_core::artifacts::PublishInput::Stdin(
                b"# Plan\n\xe4\xb8\xad\xe6\x96\x87".to_vec(),
            ),
            title: Some("Session Plan".into()),
            kind: Some(kumu_core::artifacts::ArtifactKind::Markdown),
            entry: None,
            replace: None,
            tags: vec!["design".into()],
            follow_symlinks: false,
        })
        .expect("publish a1");
        let a2 = kumu_core::artifacts::publish(kumu_core::artifacts::PublishOptions {
            store: store.clone(),
            origin: kumu_core::artifacts::Origin::new(
                "codex",
                "sess-2",
                repo_canon.to_string_lossy().as_ref(),
            ),
            input: kumu_core::artifacts::PublishInput::Stdin(b"<h1>Proto</h1>".to_vec()),
            title: Some("HTML Proto".into()),
            kind: Some(kumu_core::artifacts::ArtifactKind::Html),
            entry: None,
            replace: None,
            tags: vec![],
            follow_symlinks: false,
        })
        .expect("publish a2");

        let (tx, mut rx) = futures::channel::mpsc::unbounded();
        let repo_path_str = repo_canon.to_string_lossy().into_owned();
        std::thread::spawn(move || {
            futures::executor::block_on(async move {
                while let Some(command) = rx.next().await {
                    if let Command::Projects { reply } = command {
                        let _ = reply.send(Ok(vec![crate::control::ProjectSummary {
                            id: 1,
                            name: "repo".into(),
                            path: repo_path_str.clone(),
                            selected: true,
                        }]));
                    }
                }
            });
        });

        let handle = start_with_store(
            tx,
            false,
            0,
            "dev".into(),
            "pub-dev".into(),
            false,
            store.clone(),
        )
        .expect("start");
        let url = format!("ws://127.0.0.1:{}/?token=dev", handle.port());

        // /health returns 204 without leaking version/pid.
        {
            let mut health = TcpStream::connect(("127.0.0.1", handle.port())).expect("health");
            write!(
                health,
                "GET /health HTTP/1.1\r\nHost: 127.0.0.1:{}\r\n\r\n",
                handle.port()
            )
            .unwrap();
            let mut reader = BufReader::new(health);
            let mut status = String::new();
            reader.read_line(&mut status).unwrap();
            assert!(status.contains("204"), "health status: {status}");
        }

        // artifact.list deduplicates session vs project artifacts.
        let listed = call(
            &url,
            json!({"jsonrpc":"2.0","id":1,"method":"artifact.list","params":{"project":1,"agent":"claude","sessionId":"sess-1"}}),
        );
        assert_eq!(listed["result"]["sessionTotal"], 1);
        assert_eq!(listed["result"]["projectTotal"], 1);
        assert_eq!(listed["result"]["session"][0]["id"], a1.id());
        assert_eq!(listed["result"]["project"][0]["id"], a2.id());

        // artifact.get returns UTF-8 Markdown content.
        let got = call(
            &url,
            json!({"jsonrpc":"2.0","id":2,"method":"artifact.get","params":{"id":a1.id()}}),
        );
        assert_eq!(got["result"]["content"], "# Plan\n中文");
        assert_eq!(got["result"]["truncated"], false);

        // artifact.open starts cookie-gated server; keep one WS open while testing HTTP.
        let (mut socket, _) = connect(&url).expect("connect");
        socket
            .send(Message::Text(
                json!({"jsonrpc":"2.0","id":3,"method":"artifact.open","params":{"id":a2.id()}})
                    .to_string()
                    .into(),
            ))
            .expect("send open");
        let opened: Value = match socket.read().expect("open reply") {
            Message::Text(text) => serde_json::from_str(text.as_str()).unwrap(),
            other => panic!("unexpected: {other:?}"),
        };
        let art_port = opened["result"]["port"].as_u64().unwrap() as u16;
        assert_eq!(art_port, handle.port());
        let entry_path = opened["result"]["entryPath"].as_str().unwrap();
        let path_prefix = opened["result"]["pathPrefix"].as_str().unwrap();
        let cookie_name = opened["result"]["cookieName"].as_str().unwrap();
        let cookie_token = opened["result"]["cookieToken"].as_str().unwrap();
        let handle_id = opened["result"]["handleId"].as_str().unwrap();

        let mut http = TcpStream::connect(("127.0.0.1", art_port)).expect("connect artifact");
        write!(
            http,
            "GET {path_prefix}/{entry_path} HTTP/1.1\r\nHost: 127.0.0.1:{art_port}\r\nCookie: {cookie_name}={cookie_token}\r\n\r\n"
        )
        .unwrap();
        let mut reader = BufReader::new(http);
        let mut status = String::new();
        reader.read_line(&mut status).unwrap();
        assert!(status.contains("200"), "status: {status}");
        let mut rest = String::new();
        let _ = reader.read_to_string(&mut rest);
        assert!(rest.contains("<h1>Proto</h1>"));

        socket
            .send(Message::Text(
                json!({"jsonrpc":"2.0","id":4,"method":"artifact.close","params":{"handleId":handle_id}})
                    .to_string()
                    .into(),
            ))
            .expect("send close");
        let closed: Value = match socket.read().expect("close reply") {
            Message::Text(text) => serde_json::from_str(text.as_str()).unwrap(),
            other => panic!("unexpected: {other:?}"),
        };
        assert_eq!(closed["result"]["closed"], true);

        // git.changes, git.diff (valid + path traversal rejected), git.log, git.commitDiff.
        let changes = call(
            &url,
            json!({"jsonrpc":"2.0","id":5,"method":"git.changes","params":{"project":1}}),
        );
        assert_eq!(changes["result"]["isRepo"], true);
        assert_eq!(changes["result"]["totalUnstaged"], 2);

        let diff = call(
            &url,
            json!({"jsonrpc":"2.0","id":6,"method":"git.diff","params":{"project":1,"path":"hello.txt","staged":false}}),
        );
        assert!(diff["result"]["patch"].as_str().unwrap().contains("+line2"));

        let bad_diff = call(
            &url,
            json!({"jsonrpc":"2.0","id":7,"method":"git.diff","params":{"project":1,"path":"/etc/passwd","staged":false}}),
        );
        assert!(bad_diff["error"].is_object());

        let log = call(
            &url,
            json!({"jsonrpc":"2.0","id":8,"method":"git.log","params":{"project":1,"limit":10,"offset":0}}),
        );
        assert_eq!(log["result"]["commits"][0]["subject"], "initial commit");
        let commit_hash = log["result"]["commits"][0]["hash"].as_str().unwrap();

        let cdiff = call(
            &url,
            json!({"jsonrpc":"2.0","id":9,"method":"git.commitDiff","params":{"project":1,"hash":commit_hash}}),
        );
        assert!(
            cdiff["result"]["patch"]
                .as_str()
                .unwrap()
                .contains("+line1")
        );

        handle.stop();
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn isolates_public_and_lan_tokens_and_rotates_in_place() {
        use tungstenite::client::IntoClientRequest;
        use tungstenite::http::header::AUTHORIZATION;

        let (tx, mut rx) = futures::channel::mpsc::unbounded();
        std::thread::spawn(move || {
            futures::executor::block_on(async move { while rx.next().await.is_some() {} });
        });

        let handle = start_with_tokens(
            tx,
            false,
            0,
            "lan-secret".into(),
            "pub-secret".into(),
            false,
        )
        .expect("start");
        let base_url = format!("ws://127.0.0.1:{}/", handle.port());

        // Proxied request with LAN token is rejected.
        let mut req_lan_on_pub = base_url.clone().into_client_request().unwrap();
        req_lan_on_pub
            .headers_mut()
            .insert(AUTHORIZATION, "Bearer lan-secret".parse().unwrap());
        req_lan_on_pub
            .headers_mut()
            .insert("x-forwarded-for", "relay".parse().unwrap());
        assert!(connect(req_lan_on_pub).is_err());

        // Proxied request with query token is rejected even with the public token.
        let mut req_query_on_pub = format!("{base_url}?token=pub-secret")
            .into_client_request()
            .unwrap();
        req_query_on_pub
            .headers_mut()
            .insert("x-forwarded-for", "relay".parse().unwrap());
        assert!(connect(req_query_on_pub).is_err());

        // Proxied request with public Bearer token succeeds.
        let mut req_pub = base_url.clone().into_client_request().unwrap();
        req_pub
            .headers_mut()
            .insert(AUTHORIZATION, "Bearer pub-secret".parse().unwrap());
        req_pub
            .headers_mut()
            .insert("x-forwarded-for", "relay".parse().unwrap());
        let (mut socket, _) = connect(req_pub).expect("public bearer auth");

        // In-place token rotation disconnects existing session and accepts the new token on the same port.
        handle.rotate_tokens("lan-new".into(), "pub-new".into());
        let _ = socket.read();

        let mut req_new = base_url.into_client_request().unwrap();
        req_new
            .headers_mut()
            .insert(AUTHORIZATION, "Bearer pub-new".parse().unwrap());
        req_new
            .headers_mut()
            .insert("x-forwarded-for", "relay".parse().unwrap());
        assert!(connect(req_new).is_ok());

        let combined = connect_url_with_remote(
            Some("192.168.1.10"),
            Some(9876),
            Some("lan-new"),
            Some("https://kumu.example.com"),
            Some("pub-new"),
        );
        assert_eq!(
            combined,
            "kumu://connect?h=192.168.1.10&p=9876&t=lan-new&r=https%3A%2F%2Fkumu.example.com&rt=pub-new"
        );

        handle.stop();
    }

    #[test]
    fn classifies_relay_prefixed_artifact_routes() {
        assert!(matches!(
            classify_http_head("GET /d/dev_1234567890ab/artifacts/h9/index.html HTTP/1.1\r\nHost: x\r\n\r\n"),
            IncomingRoute::Artifact { handle_id, prefix }
                if handle_id == "h9" && prefix == "/d/dev_1234567890ab/artifacts/h9"
        ));
        assert!(matches!(
            classify_http_head(
                "GET /d/bad..id/artifacts/h9/index.html HTTP/1.1\r\nHost: x\r\n\r\n"
            ),
            IncomingRoute::NotFound
        ));
    }

    #[test]
    fn rejects_pane_resize_when_not_attached() {
        let host = fake_host();
        let port = host.port();
        let url = format!("ws://127.0.0.1:{port}/?token=dev");
        let (mut socket, _) = connect(&url).expect("connect");

        // Resizing before attach is rejected.
        socket
            .send(Message::Text(
                json!({"jsonrpc":"2.0","id":1,"method":"pane.resize","params":{"pane":1,"cols":50,"rows":30}})
                    .to_string()
                    .into(),
            ))
            .expect("send resize");
        let reply: Value = match socket.read().expect("reply") {
            Message::Text(text) => serde_json::from_str(text.as_str()).expect("json"),
            other => panic!("unexpected: {other:?}"),
        };
        assert_eq!(reply["error"]["data"]["kind"], "notAttached");

        // Attach then detach, then a late resize is rejected too.
        socket
            .send(Message::Text(
                json!({"jsonrpc":"2.0","id":2,"method":"pane.attach","params":{"pane":1,"cols":52,"rows":25}})
                    .to_string()
                    .into(),
            ))
            .expect("attach");
        let _ = socket.read().expect("attach reply");
        let _ = socket.read().expect("snapshot");
        let _ = socket.read().expect("live");

        // Named target must not bypass the per-pane attachment check.
        socket
            .send(Message::Text(
                json!({"jsonrpc":"2.0","id":25,"method":"pane.resize","params":{"pane":"other","cols":44,"rows":28}})
                    .to_string()
                    .into(),
            ))
            .expect("named resize");
        let named: Value = match socket.read().expect("named reply") {
            Message::Text(text) => serde_json::from_str(text.as_str()).expect("json"),
            other => panic!("unexpected: {other:?}"),
        };
        assert_eq!(named["error"]["data"]["kind"], "notAttached");

        socket
            .send(Message::Text(
                json!({"jsonrpc":"2.0","id":3,"method":"pane.detach","params":{"pane":1}})
                    .to_string()
                    .into(),
            ))
            .expect("detach");
        let _ = socket.read().expect("detach reply");

        socket
            .send(Message::Text(
                json!({"jsonrpc":"2.0","id":4,"method":"pane.resize","params":{"pane":1,"cols":44,"rows":28}})
                    .to_string()
                    .into(),
            ))
            .expect("late resize");
        let late: Value = match socket.read().expect("late reply") {
            Message::Text(text) => serde_json::from_str(text.as_str()).expect("json"),
            other => panic!("unexpected: {other:?}"),
        };
        assert_eq!(late["error"]["data"]["kind"], "notAttached");
        host.stop();
    }

    fn live_term_bridge(policy: KeepalivePolicy) -> (RemoteHandle, kumu_core::term::Term) {
        let (term, _wake) = kumu_core::term::Term::launch(
            "/bin/sh".into(),
            vec![
                "-c".into(),
                "i=0; while [ $i -lt 250 ]; do printf 'tick\\n'; sleep 0.04; i=$((i+1)); done"
                    .into(),
            ],
            std::env::temp_dir(),
            kumu_core::term::TermColors::default(),
        );
        term.resize_desktop(120, 35, 8, 16);
        let start = Instant::now();
        while term.snapshot().rows != 35 && start.elapsed() < Duration::from_secs(3) {
            std::thread::sleep(Duration::from_millis(10));
        }

        let (tx, mut rx) = futures::channel::mpsc::unbounded();
        let host_term = term.clone();
        std::thread::spawn(move || {
            futures::executor::block_on(async move {
                while let Some(command) = rx.next().await {
                    if let Command::Attach { size, reply, .. } = command {
                        let sub = host_term.subscribe_pty(size);
                        let _ = reply.send(Ok(AttachedPane {
                            pane: summary(1),
                            cols: sub.cols,
                            rows: sub.rows,
                            initial_ansi: sub.initial_ansi,
                            rx: sub.rx,
                            lease: sub.lease,
                        }));
                    }
                }
            });
        });

        let handle = start_with_store_and_policy(
            tx,
            false,
            0,
            "dev".into(),
            "pub-dev".into(),
            false,
            std::env::temp_dir(),
            policy,
        )
        .expect("start");
        (handle, term)
    }

    #[test]
    fn lan_dead_client_with_attached_pane_is_reaped_by_ping_timeout() {
        let policy = KeepalivePolicy {
            idle_timeout: Duration::from_secs(60),
            lan_ping_interval: Duration::from_millis(100),
            lan_dead_timeout: Duration::from_millis(350),
            proxied_attached_idle_timeout: Duration::from_secs(60),
        };
        let (handle, term) = live_term_bridge(policy);
        let url = format!("ws://127.0.0.1:{}/?token=dev", handle.port());
        let (mut socket, _) = connect(&url).expect("connect");

        socket
            .send(Message::Text(
                json!({"jsonrpc":"2.0","id":1,"method":"pane.attach","params":{"pane":1,"cols":44,"rows":24}})
                    .to_string()
                    .into(),
            ))
            .expect("attach");
        let reply = socket.read().expect("attach reply");
        assert!(matches!(reply, Message::Text(_)));
        assert!(term.has_remote_subscribers());
        assert_eq!(term.snapshot().rows, 24);

        // Stop reading/responding on the client socket (simulates half-open
        // socket after phone lock). Outbound PTY ticks must not keep it alive.
        let deadline = Instant::now() + Duration::from_secs(3);
        while (term.has_remote_subscribers() || term.snapshot().rows != 35)
            && Instant::now() < deadline
        {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(
            !term.has_remote_subscribers(),
            "dead LAN client should have been reaped"
        );
        assert_eq!(
            term.snapshot().rows,
            35,
            "desktop rows should restore automatically after dead client is reaped"
        );
        drop(socket);
        handle.stop();
    }

    #[test]
    fn proxied_attached_client_closes_and_releases_lease_after_inbound_silence() {
        use tungstenite::client::IntoClientRequest;
        use tungstenite::http::header::AUTHORIZATION;

        let policy = KeepalivePolicy {
            idle_timeout: Duration::from_secs(60),
            lan_ping_interval: Duration::from_secs(60),
            lan_dead_timeout: Duration::from_secs(60),
            proxied_attached_idle_timeout: Duration::from_millis(350),
        };
        let (handle, term) = live_term_bridge(policy);
        let base_url = format!("ws://127.0.0.1:{}/", handle.port());
        let mut req = base_url.into_client_request().unwrap();
        req.headers_mut()
            .insert(AUTHORIZATION, "Bearer pub-dev".parse().unwrap());
        req.headers_mut()
            .insert("x-forwarded-for", "relay".parse().unwrap());
        let (mut socket, _) = connect(req).expect("connect proxied");

        socket
            .send(Message::Text(
                json!({"jsonrpc":"2.0","id":1,"method":"pane.attach","params":{"pane":1,"cols":44,"rows":24}})
                    .to_string()
                    .into(),
            ))
            .expect("attach");
        let reply = socket.read().expect("attach reply");
        assert!(matches!(reply, Message::Text(_)));
        assert!(term.has_remote_subscribers());

        // Client stays silent past proxied_attached_idle_timeout: server must
        // close the session, release the lease, and restore desktop rows so
        // the client detects the close and re-attaches when returning.
        let deadline = Instant::now() + Duration::from_secs(3);
        while (term.has_remote_subscribers() || term.snapshot().rows != 35)
            && Instant::now() < deadline
        {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(!term.has_remote_subscribers());
        assert_eq!(term.snapshot().rows, 35);

        let closed = loop {
            match socket.read() {
                Ok(Message::Binary(_)) => continue,
                Ok(Message::Close(_)) | Err(_) => break true,
                Ok(other) => panic!("unexpected frame after proxied silence timeout: {other:?}"),
            }
        };
        assert!(closed);
        handle.stop();
    }
}

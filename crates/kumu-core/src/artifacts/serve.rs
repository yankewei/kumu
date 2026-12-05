//! A loopback HTTP server for one artifact directory.
//!
//! The platform web view loads `http://127.0.0.1:<port>/<entry>`, so relative
//! CSS/JS/images and root-relative `/assets/...` links resolve the way the
//! artifact author wrote them. The server is bound to loopback, serves only
//! files inside the artifact directory, and stops when the reading sheet drops.

use std::fs;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use super::ArtifactError;

const READ_LIMIT: usize = 8 * 1024;
const IO_TIMEOUT: Duration = Duration::from_secs(2);
const MAX_CONCURRENT_REQUESTS: usize = 32;

#[derive(Clone)]
struct CookieAuth {
    name: String,
    token: String,
}

pub struct ArtifactServer {
    origin: String,
    port: u16,
    entry_path: String,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl ArtifactServer {
    /// Serve `root` on an ephemeral loopback port, with `entry` as the page the
    /// reading sheet loads.
    pub fn start(root: &Path, entry: &Path) -> Result<Self, ArtifactError> {
        Self::start_inner(root, entry, false, None)
    }

    /// Serve `root` for a remote mobile client on an ephemeral port (bound to
    /// `0.0.0.0` when `bind_all` is true, otherwise loopback), requiring the
    /// per-artifact Cookie (or Bearer token) on every request.
    pub fn start_remote(
        root: &Path,
        entry: &Path,
        bind_all: bool,
        cookie_name: impl Into<String>,
        cookie_token: impl Into<String>,
    ) -> Result<Self, ArtifactError> {
        let name = cookie_name.into();
        let token = cookie_token.into();
        if name.is_empty() || token.is_empty() {
            return Err(ArtifactError::new(
                "cookie name and token must be non-empty",
            ));
        }
        Self::start_inner(root, entry, bind_all, Some(CookieAuth { name, token }))
    }

    fn start_inner(
        root: &Path,
        entry: &Path,
        bind_all: bool,
        auth: Option<CookieAuth>,
    ) -> Result<Self, ArtifactError> {
        let (root, entry_path) = canonicalize_entry(root, entry)?;

        let bind_addr = if bind_all { "0.0.0.0:0" } else { "127.0.0.1:0" };
        let listener = TcpListener::bind(bind_addr)?;
        let port = listener.local_addr()?.port();
        let origin = format!("http://127.0.0.1:{port}");

        let stop = Arc::new(AtomicBool::new(false));
        let stop_thread = Arc::clone(&stop);
        let active = Arc::new(AtomicUsize::new(0));
        let serve_root = root;
        let auth = auth.map(Arc::new);
        let thread = thread::Builder::new()
            .name("kumu-artifact-server".into())
            .spawn(move || {
                for incoming in listener.incoming() {
                    if stop_thread.load(Ordering::Acquire) {
                        break;
                    }
                    let Ok(mut stream) = incoming else {
                        break;
                    };
                    if active.fetch_add(1, Ordering::AcqRel) >= MAX_CONCURRENT_REQUESTS {
                        active.fetch_sub(1, Ordering::AcqRel);
                        respond(&mut stream, 503, "text/plain", b"too many requests", false);
                        continue;
                    }
                    let root = serve_root.clone();
                    let active_req = Arc::clone(&active);
                    let req_auth = auth.clone();
                    let spawned = thread::Builder::new()
                        .name("kumu-artifact-request".into())
                        .spawn(move || {
                            serve(stream, &root, req_auth.as_deref());
                            active_req.fetch_sub(1, Ordering::AcqRel);
                        });
                    if spawned.is_err() {
                        active.fetch_sub(1, Ordering::AcqRel);
                    }
                }
            })?;

        Ok(Self {
            origin,
            port,
            entry_path,
            stop,
            thread: Some(thread),
        })
    }

    /// `http://127.0.0.1:<port>/<entry>`.
    pub fn entry_url(&self) -> String {
        format!("{}/{}", self.origin, self.entry_path)
    }

    /// The loopback origin every artifact page and asset shares.
    pub fn origin(&self) -> &str {
        &self.origin
    }

    /// The bound TCP port.
    pub fn port(&self) -> u16 {
        self.port
    }

    /// Encoded relative path to the artifact entry file (without leading `/`).
    pub fn entry_path(&self) -> &str {
        &self.entry_path
    }
}

impl Drop for ArtifactServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        // Wake the blocking `accept()` immediately without polling.
        let addr = std::net::SocketAddr::from(([127, 0, 0, 1], self.port));
        let _ = TcpStream::connect_timeout(&addr, Duration::from_millis(100));
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// Validate that `entry` lives inside `root` and return `(canonical_root, encoded_entry_path)`.
pub fn canonicalize_entry(root: &Path, entry: &Path) -> Result<(PathBuf, String), ArtifactError> {
    let root = fs::canonicalize(root)?;
    let entry = fs::canonicalize(entry)?;
    if !entry.starts_with(&root) {
        return Err(ArtifactError(format!(
            "{} is outside the artifact directory",
            entry.display()
        )));
    }
    let entry_path = entry
        .strip_prefix(&root)
        .map_err(|error| ArtifactError(error.to_string()))?;
    Ok((root, encode_path(entry_path)))
}

/// Serve a single HTTP request multiplexed on the main remote bridge port under
/// `path_prefix` (e.g. `"/artifacts/<handle_id>"`), requiring Cookie or Bearer
/// authentication.
pub fn serve_prefixed_http(
    stream: TcpStream,
    root: &Path,
    path_prefix: &str,
    cookie_name: &str,
    cookie_token: &str,
) {
    let auth = CookieAuth {
        name: cookie_name.to_owned(),
        token: cookie_token.to_owned(),
    };
    serve_with_prefix(stream, root, Some(path_prefix), Some(&auth));
}

fn serve(stream: TcpStream, root: &Path, auth: Option<&CookieAuth>) {
    serve_with_prefix(stream, root, None, auth);
}

fn serve_with_prefix(
    mut stream: TcpStream,
    root: &Path,
    path_prefix: Option<&str>,
    auth: Option<&CookieAuth>,
) {
    let _ = stream.set_read_timeout(Some(IO_TIMEOUT));
    let _ = stream.set_write_timeout(Some(IO_TIMEOUT));

    let mut request = Vec::with_capacity(1024);
    let mut buffer = [0u8; 1024];
    while request.len() < READ_LIMIT {
        match stream.read(&mut buffer) {
            Ok(0) => break,
            Ok(read) => {
                request.extend_from_slice(&buffer[..read]);
                if request.windows(4).any(|window| window == b"\r\n\r\n") {
                    break;
                }
            }
            Err(_) => return,
        }
    }
    let Ok(text) = String::from_utf8(request) else {
        respond(&mut stream, 400, "text/plain", b"bad request", false);
        return;
    };
    let Some(line) = text.lines().next() else {
        respond(&mut stream, 400, "text/plain", b"bad request", false);
        return;
    };
    if let Some(auth) = auth
        && !request_authorized(&text, auth)
    {
        respond(&mut stream, 401, "text/plain", b"unauthorized", false);
        return;
    }
    let mut parts = line.split_whitespace();
    let (Some(method), Some(target)) = (parts.next(), parts.next()) else {
        respond(&mut stream, 400, "text/plain", b"bad request", false);
        return;
    };
    if !matches!(method, "GET" | "HEAD") {
        respond(&mut stream, 405, "text/plain", b"method not allowed", false);
        return;
    }

    let stripped_target = if let Some(prefix) = path_prefix {
        let path_only = target.split(['?', '#']).next().unwrap_or(target);
        match path_only.strip_prefix(prefix) {
            Some("") => "/",
            Some(rest) if rest.starts_with('/') => rest,
            _ => {
                respond(&mut stream, 404, "text/plain", b"not found", false);
                return;
            }
        }
    } else {
        target
    };

    let Some(relative) = decode_request_path(stripped_target) else {
        respond(&mut stream, 404, "text/plain", b"not found", false);
        return;
    };
    let mut path = root.join(relative);
    if path.is_dir() {
        path.push("index.html");
    }
    let Ok(path) = fs::canonicalize(&path) else {
        respond(&mut stream, 404, "text/plain", b"not found", false);
        return;
    };
    if !path.starts_with(root) || !path.is_file() {
        respond(&mut stream, 403, "text/plain", b"forbidden", false);
        return;
    }
    let Ok(bytes) = fs::read(&path) else {
        respond(&mut stream, 404, "text/plain", b"not found", false);
        return;
    };
    let mime = mime_type(&path);
    // When mounted under `/artifacts/<handle>/`, root-relative references such as
    // `src="/assets/app.js"` would otherwise resolve against the server root. Rewrite
    // the common HTML/CSS/SVG forms so a published site keeps working unchanged.
    let body = match path_prefix {
        Some(prefix) if responds_with_urls(mime) => match std::str::from_utf8(&bytes) {
            Ok(text) => rewrite_root_relative_urls(text, prefix).into_bytes(),
            // Non-UTF-8 text is left untouched rather than risking corruption.
            Err(_) => bytes,
        },
        _ => bytes,
    };
    respond(&mut stream, 200, mime, &body, method == "HEAD");
}

/// File types whose contents may embed root-relative URLs worth rewriting.
fn responds_with_urls(mime: &str) -> bool {
    mime.starts_with("text/html") || mime.starts_with("text/css") || mime.starts_with("image/svg")
}

/// Rewrite root-relative URL references (`href="/x"`, `src="/x"`, CSS `url(/x)`)
/// so they resolve below `prefix` instead of at the server root.
///
/// Protocol-relative (`//host/x`) and already-prefixed (`/artifacts/<id>/x`)
/// references are left untouched. This is intentionally a textual rewrite of the
/// common attribute/CSS forms; URLs assembled dynamically in JavaScript or the
/// non-first candidates of a `srcset` are not covered.
fn rewrite_root_relative_urls(text: &str, prefix: &str) -> String {
    let prefix = prefix.trim_end_matches('/');
    if prefix.is_empty() {
        return text.to_owned();
    }
    const MARKERS: [&str; 5] = ["=\"/", "='/", "url(/", "url(\"/", "url('/"];
    let mut out = String::with_capacity(text.len() + 64);
    let mut rest = text;
    loop {
        let mut earliest: Option<(usize, usize)> = None;
        for marker in MARKERS {
            if let Some(pos) = rest.find(marker)
                && earliest.is_none_or(|(best, _)| pos < best)
            {
                earliest = Some((pos, marker.len()));
            }
        }
        let Some((pos, len)) = earliest else {
            out.push_str(rest);
            return out;
        };
        // Every marker ends with `/`, which is the start of the URL reference.
        let slash = pos + len - 1;
        let before = &rest[..slash];
        let after = &rest[slash..];
        let already_prefixed = after == prefix
            || (after.starts_with(prefix) && after.as_bytes().get(prefix.len()) == Some(&b'/'));
        out.push_str(before);
        if !after.starts_with("//") && !already_prefixed {
            out.push_str(prefix);
        }
        rest = after;
    }
}

fn request_authorized(raw_request: &str, auth: &CookieAuth) -> bool {
    let bearer = format!("Bearer {}", auth.token);
    for line in raw_request.lines().skip(1) {
        if line.is_empty() {
            break;
        }
        let Some((name, value)) = line.split_once(':') else {
            continue;
        };
        let name = name.trim();
        let value = value.trim();
        if name.eq_ignore_ascii_case("authorization")
            && constant_time_eq(value.as_bytes(), bearer.as_bytes())
        {
            return true;
        }
        if name.eq_ignore_ascii_case("cookie") {
            for pair in value.split(';') {
                if let Some((k, v)) = pair.trim().split_once('=')
                    && k.trim() == auth.name
                    && constant_time_eq(v.trim().as_bytes(), auth.token.as_bytes())
                {
                    return true;
                }
            }
        }
    }
    false
}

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

fn respond(stream: &mut TcpStream, status: u16, mime: &str, body: &[u8], head: bool) {
    let reason = match status {
        200 => "OK",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        503 => "Service Unavailable",
        _ => "Error",
    };
    let header = format!(
        "HTTP/1.1 {status} {reason}\r\n\
         Content-Type: {mime}\r\n\
         Content-Length: {}\r\n\
         Cache-Control: no-store\r\n\
         Content-Security-Policy: frame-ancestors 'self'\r\n\
         Referrer-Policy: no-referrer\r\n\
         X-Content-Type-Options: nosniff\r\n\
         Connection: close\r\n\r\n",
        body.len()
    );
    let _ = stream.write_all(header.as_bytes());
    if !head {
        let _ = stream.write_all(body);
    }
    let _ = stream.flush();
}

fn decode_request_path(target: &str) -> Option<PathBuf> {
    let target = target.split(['?', '#']).next().unwrap_or(target);
    let target = target.strip_prefix('/').unwrap_or(target);
    let bytes = target.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' {
            let high = hex(*bytes.get(index + 1)?)?;
            let low = hex(*bytes.get(index + 2)?)?;
            decoded.push((high << 4) | low);
            index += 3;
        } else {
            decoded.push(bytes[index]);
            index += 1;
        }
    }
    let decoded = String::from_utf8(decoded).ok()?;
    let mut path = PathBuf::new();
    for component in Path::new(&decoded).components() {
        match component {
            Component::Normal(part) => path.push(part),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    Some(path)
}

fn hex(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

fn encode_path(path: &Path) -> String {
    let mut out = String::new();
    for byte in path.to_string_lossy().bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~' | b'/') {
            out.push(byte as char);
        } else {
            use std::fmt::Write as _;
            let _ = write!(&mut out, "%{byte:02X}");
        }
    }
    out
}

fn mime_type(path: &Path) -> &'static str {
    match path
        .extension()
        .and_then(|extension| extension.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase()
        .as_str()
    {
        "html" | "htm" => "text/html; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "json" => "application/json",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "avif" => "image/avif",
        "ico" => "image/x-icon",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        "ttf" => "font/ttf",
        "otf" => "font/otf",
        "wasm" => "application/wasm",
        "xml" => "application/xml",
        "txt" | "md" => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader};

    fn get(url: &str, path: &str) -> (u16, String) {
        let address = url
            .trim_start_matches("http://")
            .split('/')
            .next()
            .expect("authority");
        let mut stream = TcpStream::connect(address).expect("connect");
        write!(stream, "GET {path} HTTP/1.1\r\nHost: {address}\r\n\r\n").expect("request");
        let mut reader = BufReader::new(stream);
        let mut status = String::new();
        reader.read_line(&mut status).expect("status");
        let mut length = 0;
        loop {
            let mut line = String::new();
            reader.read_line(&mut line).expect("header");
            if line == "\r\n" || line.is_empty() {
                break;
            }
            if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                length = value.trim().parse().unwrap_or(0);
            }
        }
        let mut body = vec![0u8; length];
        reader.read_exact(&mut body).expect("body");
        (
            status
                .split_whitespace()
                .nth(1)
                .and_then(|code| code.parse().ok())
                .unwrap_or(0),
            String::from_utf8_lossy(&body).into_owned(),
        )
    }

    #[test]
    fn paths_round_trip_and_spaces_are_encoded() {
        let encoded = encode_path(Path::new("assets/a b.css"));
        assert_eq!(encoded, "assets/a%20b.css");
        assert_eq!(
            decode_request_path("/assets/a%20b.css").expect("decode"),
            PathBuf::from("assets/a b.css")
        );
    }

    #[test]
    fn rewrites_root_relative_urls_under_the_prefix() {
        let prefix = "/artifacts/h";
        assert_eq!(
            rewrite_root_relative_urls("<img src=\"/a.png\"><a href='/b'>", prefix),
            "<img src=\"/artifacts/h/a.png\"><a href='/artifacts/h/b'>"
        );
        assert_eq!(
            rewrite_root_relative_urls("body{background:url(/bg.png)}", prefix),
            "body{background:url(/artifacts/h/bg.png)}"
        );
        // Protocol-relative and already-prefixed URLs must be preserved.
        assert_eq!(
            rewrite_root_relative_urls("src=\"//cdn/x\" href=\"/artifacts/h/y\"", prefix),
            "src=\"//cdn/x\" href=\"/artifacts/h/y\""
        );
    }

    #[test]
    fn serves_the_entry_and_relative_assets_inside_the_artifact() {
        let root = std::env::temp_dir().join(format!(
            "kumu-artifact-server-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .subsec_nanos()
        ));
        fs::create_dir_all(root.join("assets")).unwrap();
        fs::write(root.join("index.html"), "<h1>Hello</h1>").unwrap();
        fs::write(root.join("assets/app.css"), "body{}").unwrap();
        let entry = root.join("index.html");
        let server = ArtifactServer::start(&root, &entry).expect("start server");
        let origin = server.origin().to_string();
        let (status, body) = get(&origin, "/index.html");
        assert_eq!(status, 200);
        assert!(body.contains("Hello"));
        let (status, body) = get(&origin, "/assets/app.css");
        assert_eq!(status, 200);
        assert_eq!(body, "body{}");
        // `/` resolves to index.html.
        let (status, _) = get(&origin, "/");
        assert_eq!(status, 200);
        drop(server);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn refuses_paths_outside_the_artifact() {
        let root = std::env::temp_dir().join(format!(
            "kumu-artifact-server-deny-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .subsec_nanos()
        ));
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join("index.html"), "safe").unwrap();
        fs::write(root.with_extension("secret"), "secret").unwrap();
        let server = ArtifactServer::start(&root, &root.join("index.html")).expect("start");
        let origin = server.origin().to_string();
        let (status, body) = get(&origin, "/../secret");
        assert_ne!(status, 200, "{body}");
        assert!(!body.contains("secret"));
        let (status, _) = get(&origin, "/%2e%2e/secret");
        assert_ne!(status, 200);
        drop(server);
        let _ = fs::remove_file(root.with_extension("secret"));
        let _ = fs::remove_dir_all(&root);
    }

    fn get_with_header(url: &str, path: &str, extra_header: Option<&str>) -> (u16, String) {
        let address = url
            .trim_start_matches("http://")
            .split('/')
            .next()
            .expect("authority");
        let mut stream = TcpStream::connect(address).expect("connect");
        match extra_header {
            Some(header) => {
                write!(
                    stream,
                    "GET {path} HTTP/1.1\r\nHost: {address}\r\n{header}\r\n\r\n"
                )
            }
            None => write!(stream, "GET {path} HTTP/1.1\r\nHost: {address}\r\n\r\n"),
        }
        .expect("request");
        let mut reader = BufReader::new(stream);
        let mut status = String::new();
        reader.read_line(&mut status).expect("status");
        let mut length = 0;
        loop {
            let mut line = String::new();
            reader.read_line(&mut line).expect("header");
            if line == "\r\n" || line.is_empty() {
                break;
            }
            if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                length = value.trim().parse().unwrap_or(0);
            }
        }
        let mut body = vec![0u8; length];
        reader.read_exact(&mut body).expect("body");
        (
            status
                .split_whitespace()
                .nth(1)
                .and_then(|code| code.parse().ok())
                .unwrap_or(0),
            String::from_utf8_lossy(&body).into_owned(),
        )
    }

    #[test]
    fn remote_server_requires_matching_cookie_or_bearer() {
        let root = std::env::temp_dir().join(format!(
            "kumu-artifact-remote-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .subsec_nanos()
        ));
        fs::create_dir_all(root.join("assets")).unwrap();
        fs::write(root.join("index.html"), "<h1>Remote</h1>").unwrap();
        fs::write(root.join("assets/app.js"), "console.log(1);").unwrap();
        let server = ArtifactServer::start_remote(
            &root,
            &root.join("index.html"),
            false,
            "kumu_artifact_token",
            "secret-tok",
        )
        .expect("start remote");
        let origin = server.origin().to_string();

        assert_eq!(get_with_header(&origin, "/index.html", None).0, 401);
        assert_eq!(
            get_with_header(
                &origin,
                "/index.html",
                Some("Cookie: kumu_artifact_token=wrong")
            )
            .0,
            401
        );
        let (status, body) = get_with_header(
            &origin,
            "/index.html",
            Some("Cookie: foo=bar; kumu_artifact_token=secret-tok"),
        );
        assert_eq!(status, 200);
        assert!(body.contains("Remote"));

        let (status, asset) = get_with_header(
            &origin,
            "/assets/app.js",
            Some("Cookie: kumu_artifact_token=secret-tok"),
        );
        assert_eq!(status, 200);
        assert_eq!(asset, "console.log(1);");

        drop(server);
        let _ = fs::remove_dir_all(&root);
    }
}

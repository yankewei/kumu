use std::net::{TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use futures::channel::mpsc::UnboundedSender;
use serde_json::{Value, json};
use tungstenite::handshake::server::{ErrorResponse, Request, Response};
use tungstenite::http::StatusCode;
use tungstenite::protocol::WebSocketConfig;
use tungstenite::{Message, accept_hdr_with_config};

use kumu_protocol::{PROTOCOL_VERSION, RpcError, RpcRequest, RpcResponse};

use crate::control::{Command, ControlError};

/// Same ceiling as the Unix control socket.
const MAX_CONNECTIONS: usize = 32;
/// One request is a pane id plus a reply; a megabyte is already generous.
const MAX_MESSAGE_BYTES: usize = 256 * 1024;
/// An idle phone connection is dropped rather than held forever.
const READ_TIMEOUT: Duration = Duration::from_secs(600);

/// Bind the bridge and start accepting connections. Returns the actual port
/// (useful when `port` is 0 in tests).
pub fn start(commands: UnboundedSender<Command>, port: u16, token: String) -> std::io::Result<u16> {
    if token.is_empty() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "a non-empty remote token is required",
        ));
    }
    let listener = TcpListener::bind(("127.0.0.1", port))?;
    let port = listener.local_addr()?.port();
    let active = Arc::new(AtomicUsize::new(0));
    std::thread::Builder::new()
        .name("kumu-remote".into())
        .spawn(move || {
            for stream in listener.incoming().flatten() {
                if active.fetch_add(1, Ordering::AcqRel) >= MAX_CONNECTIONS {
                    active.fetch_sub(1, Ordering::AcqRel);
                    drop(stream);
                    continue;
                }
                let guard = ConnectionGuard(Arc::clone(&active));
                let commands = commands.clone();
                let token = token.clone();
                let _ = std::thread::Builder::new()
                    .name("kumu-remote-client".into())
                    .spawn(move || {
                        let _guard = guard;
                        serve(stream, commands, token);
                    });
            }
        })?;
    Ok(port)
}

/// Decrements the live-connection count when a client thread ends.
struct ConnectionGuard(Arc<AtomicUsize>);

impl Drop for ConnectionGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

// `tungstenite` fixes the handshake callback's error type to `ErrorResponse`,
// which is large; boxing it is not possible without changing the API.
#[allow(clippy::result_large_err)]
fn serve(stream: TcpStream, commands: UnboundedSender<Command>, token: String) {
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
    let _ = socket.get_mut().set_read_timeout(Some(READ_TIMEOUT));
    loop {
        match socket.read() {
            Ok(Message::Text(text)) => {
                if let Some(reply) = handle(&commands, text.as_str())
                    && socket.send(Message::Text(reply.into())).is_err()
                {
                    break;
                }
            }
            Ok(Message::Ping(payload)) => {
                let _ = socket.send(Message::Pong(payload));
            }
            Ok(Message::Close(_)) | Err(_) => break,
            Ok(_) => {}
        }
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

fn handle(commands: &UnboundedSender<Command>, text: &str) -> Option<String> {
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
    let response = match dispatch(commands, &request.method, request.params) {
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
    let request = kumu_protocol::request_from_rpc(method, params)
        .map_err(|message| ControlError::new("badRequest", message))?;
    // One command table for both transports: the bridge does not duplicate the
    // pane ops the Unix socket already serves.
    crate::control::ask(commands, request)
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
}

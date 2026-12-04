//! Wire protocol shared by the desktop, the host, and the mobile client.
//!
//! M0 keeps the existing pane types in `kumu-core` and re-exports them here so
//! there is one source of truth while the remote transport is being built. The
//! JSON-RPC envelope and event types below are new; they are what the mobile
//! app will speak.
//!
//! TODO(M1): move the serde DTOs out of `kumu-core` so this crate does not
//! depend on the runtime.

pub use kumu_core::control::{
    ArtifactNotifyResult, CloseResult, ControlError, PaneContent, PaneSummary, PaneTarget, Request,
    RequestLine, ScrollDirection, ScrollResult, SendResult, SplitResult, WaitResult,
};

use serde::{Deserialize, Serialize};

/// Bumped whenever a client-visible shape changes incompatibly.
pub const PROTOCOL_VERSION: u32 = 1;

/// One JSON-RPC request. `id` is absent for notifications.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct RpcRequest {
    pub jsonrpc: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<u64>,
    pub method: String,
    #[serde(default)]
    pub params: serde_json::Value,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct RpcError {
    pub code: i32,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<serde_json::Value>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct RpcResponse {
    pub jsonrpc: String,
    pub id: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<serde_json::Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<RpcError>,
}

/// Server-initiated event. `event` is the method name (`pane.updated`, …).
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct RpcNotification {
    pub jsonrpc: String,
    pub method: String,
    #[serde(default)]
    pub params: serde_json::Value,
}

/// Agent attention kinds surfaced to the Inbox.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum AttentionKind {
    Permission,
    Input,
}

impl AttentionKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Permission => "permission",
            Self::Input => "input",
        }
    }
}

/// Why a pane is being surfaced to the user.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Attention {
    pub kind: AttentionKind,
    /// Short, already-sanitized summary (the pending command, the question, …).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
}

// ---------------------------------------------------------------------------
// RPC method → existing control op
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ReadParams {
    pane: PaneTarget,
    #[serde(default)]
    from: Option<u64>,
    #[serde(default)]
    history: usize,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SendParams {
    pane: PaneTarget,
    #[serde(default)]
    from: Option<u64>,
    text: String,
    #[serde(default = "submit_by_default")]
    enter: bool,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct KeyParams {
    pane: PaneTarget,
    #[serde(default)]
    from: Option<u64>,
    key: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ScrollParams {
    pane: PaneTarget,
    #[serde(default)]
    from: Option<u64>,
    direction: ScrollDirection,
    #[serde(default)]
    lines: Option<u16>,
    #[serde(default)]
    col: Option<u16>,
    #[serde(default)]
    row: Option<u16>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SplitParams {
    direction: String,
    agent: String,
    #[serde(default)]
    from: Option<u64>,
    #[serde(default)]
    prompt: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CloseParams {
    pane: PaneTarget,
    #[serde(default)]
    from: Option<u64>,
    #[serde(default)]
    allow_self: bool,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct WaitParams {
    pane: PaneTarget,
    #[serde(default)]
    from: Option<u64>,
    #[serde(default = "default_wait_secs")]
    timeout_secs: u64,
    #[serde(default)]
    next: bool,
}

fn submit_by_default() -> bool {
    true
}

fn default_wait_secs() -> u64 {
    110
}

fn parse<T: serde::de::DeserializeOwned>(value: serde_json::Value) -> Result<T, String> {
    serde_json::from_value(value).map_err(|error| error.to_string())
}

/// Turn a JSON-RPC method + params into the existing control request.
///
/// Keeping this mapping here means the local Unix socket and the remote
/// WebSocket speak the same ops; a new pane command only needs one arm.
pub fn request_from_rpc(method: &str, params: serde_json::Value) -> Result<Request, String> {
    match method {
        "pane.list" | "panes" => Ok(Request::Panes),
        "pane.read" => {
            let p: ReadParams = parse(params)?;
            Ok(Request::Read {
                pane: p.pane,
                from: p.from,
                history: p.history,
            })
        }
        "pane.send" => {
            let p: SendParams = parse(params)?;
            Ok(Request::Send {
                pane: p.pane,
                from: p.from,
                text: p.text,
                enter: p.enter,
            })
        }
        "pane.key" => {
            let p: KeyParams = parse(params)?;
            Ok(Request::Key {
                pane: p.pane,
                from: p.from,
                key: p.key,
            })
        }
        "pane.scroll" => {
            let p: ScrollParams = parse(params)?;
            Ok(Request::Scroll {
                pane: p.pane,
                from: p.from,
                direction: p.direction,
                lines: p.lines,
                col: p.col,
                row: p.row,
            })
        }
        "pane.split" => {
            let p: SplitParams = parse(params)?;
            Ok(Request::Split {
                direction: p.direction,
                agent: p.agent,
                from: p.from,
                prompt: p.prompt,
            })
        }
        "pane.close" => {
            let p: CloseParams = parse(params)?;
            Ok(Request::Close {
                pane: p.pane,
                from: p.from,
                allow_self: p.allow_self,
            })
        }
        "agent.wait" => {
            let p: WaitParams = parse(params)?;
            Ok(Request::Wait {
                pane: p.pane,
                from: p.from,
                timeout_secs: p.timeout_secs,
                next: p.next,
            })
        }
        other => Err(format!("unknown method '{other}'")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn maps_mobile_methods_to_control_ops() {
        assert!(matches!(
            request_from_rpc("pane.list", json!({})),
            Ok(Request::Panes)
        ));
        assert!(matches!(
            request_from_rpc("pane.read", json!({"pane": 7, "history": 40})),
            Ok(Request::Read { history: 40, .. })
        ));
        assert!(matches!(
            request_from_rpc("pane.key", json!({"pane": 7, "key": "ctrl-c"})),
            Ok(Request::Key { ref key, .. }) if key == "ctrl-c"
        ));
        assert!(matches!(
            request_from_rpc("pane.send", json!({"pane": 7, "text": "y"})),
            Ok(Request::Send { enter: true, .. })
        ));
        assert!(matches!(
            request_from_rpc("agent.wait", json!({"pane": 7})),
            Ok(Request::Wait {
                timeout_secs: 110,
                ..
            })
        ));
        assert!(request_from_rpc("nope", json!({})).is_err());
    }
}

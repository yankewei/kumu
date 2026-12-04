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

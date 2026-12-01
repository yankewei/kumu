//! Retired Model Context Protocol (MCP) server, kept as a stub.
//!
//! Kumu's tools are the `kumu` CLI plus the `kumu-panes` / `kumu-artifacts`
//! skills (see `docs/agent-tools-cli-only.md`). Nothing registers an MCP server
//! any more, and `~/.kumu/bin/kumu-mcp` is deleted on upgrade.
//!
//! What is left exists only so an old client config fails softly. Without a
//! `mcp` subcommand, `kumu mcp serve` would fall through to the GUI and a
//! window would pop up in the middle of an agent session. So this file answers
//! `initialize`, returns an empty `tools/list`, and explains the replacement on
//! `tools/call`, and keeps `uninstall` / `status` for inspecting and clearing a
//! registration the upgrade missed.

use std::io::{BufRead, BufReader, Write};

use serde_json::{Value, json};

use super::cli::{print_json, runtime_error, usage_error};

/// Latest MCP protocol version this stub negotiates.
pub const LATEST_PROTOCOL_VERSION: &str = "2026-07-28";

/// Protocol versions negotiated during legacy `initialize` handshakes.
const SUPPORTED_VERSIONS: [&str; 5] = [
    LATEST_PROTOCOL_VERSION,
    "2025-11-25",
    "2025-06-18",
    "2025-03-26",
    "2024-11-05",
];

const RETIRED_NOTICE: &str = "\
Kumu's MCP server has been retired. Its tools are now the `kumu` command
(kumu panes, kumu pane read|scroll|split|send|wait|close, kumu artifact …)
plus the kumu-panes and kumu-artifacts skills.

Run `kumu integration install` to set them up, then restart the agent.";

const MCP_USAGE: &str = "\
usage:
  kumu mcp [serve]
  kumu mcp install
  kumu mcp uninstall [AGENT|all]
  kumu mcp status [--json]

Kumu no longer ships an MCP server. `serve` answers an old client with no
tools; `uninstall` and `status` inspect and remove registrations older
versions left behind. Use `kumu integration install` for the current setup.";

pub(super) fn mcp_cli(args: &[String]) -> i32 {
    match args.first().map(String::as_str) {
        None | Some("serve") => serve_stdio(),
        Some("install") => retired_install(),
        Some("uninstall") | Some("remove") => manage_registration(&args[1..]),
        Some("status") => status_cli(&args[1..]),
        Some("-h" | "--help" | "help") => {
            println!("{MCP_USAGE}");
            0
        }
        Some(other) => usage_error(&format!("unknown mcp subcommand {other}")),
    }
}

fn retired_install() -> i32 {
    println!("{RETIRED_NOTICE}");
    0
}

fn manage_registration(args: &[String]) -> i32 {
    let target = match args {
        [] => "all",
        [only] if only == "-h" || only == "--help" => {
            println!("{MCP_USAGE}");
            return 0;
        }
        [only] => only.as_str(),
        _ => return usage_error("expected at most one agent id or 'all'"),
    };
    let agents: Vec<&'static str> = if target == "all" {
        crate::agent::integration::mcp_agents().to_vec()
    } else {
        let Some(id) = crate::agent::id_for(target) else {
            return usage_error(&format!("unknown agent '{target}'"));
        };
        if !crate::agent::integration::supports_mcp(id) {
            return runtime_error(&format!(
                "{id} uses Kumu's native extension instead of external MCP config"
            ));
        }
        vec![id]
    };

    let mut failed = false;
    for agent in agents {
        match crate::agent::integration::uninstall_mcp(agent) {
            Ok(()) => println!("{agent}: removed"),
            Err(error) => {
                eprintln!("{agent}: {error}");
                failed = true;
            }
        }
    }
    crate::agent::integration::remove_mcp_wrapper_if_unused();
    if failed { 1 } else { 0 }
}

fn status_cli(args: &[String]) -> i32 {
    let mut json_out = false;
    for arg in args {
        match arg.as_str() {
            "--json" => json_out = true,
            "-h" | "--help" => {
                println!("{MCP_USAGE}");
                return 0;
            }
            other => return usage_error(&format!("unknown option {other}")),
        }
    }
    let wrapper = crate::agent::integration::mcp_wrapper_path()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_default();
    let mut rows = Vec::new();
    for &agent in crate::agent::integration::mcp_agents() {
        let state = match crate::agent::integration::mcp_status(agent) {
            Ok(crate::agent::integration::Status::Registered) => "registered".to_string(),
            Ok(crate::agent::integration::Status::NeedsRepair) => "needs_repair".to_string(),
            Ok(crate::agent::integration::Status::Missing) => "missing".to_string(),
            Err(err) => format!("error: {err}"),
        };
        rows.push(json!({ "agent": agent, "status": state }));
    }
    if json_out {
        return print_json(&json!({
            "retired": true,
            "protocolVersion": LATEST_PROTOCOL_VERSION,
            "wrapper": wrapper,
            "agents": rows,
        }));
    }
    println!("retired: run `kumu integration install` for the current tools");
    println!("wrapper: {wrapper}");
    for row in rows {
        println!(
            "{:<10} {}",
            row["agent"].as_str().unwrap_or(""),
            row["status"].as_str().unwrap_or("")
        );
    }
    0
}

/// Run the stdio NDJSON loop until EOF on stdin.
fn serve_stdio() -> i32 {
    let stdin = std::io::stdin();
    let stdout = std::io::stdout();
    let mut reader = BufReader::new(stdin.lock());
    let mut writer = stdout.lock();
    let mut line = String::new();

    loop {
        line.clear();
        match reader.read_line(&mut line) {
            Ok(0) => return 0,
            Ok(_) => {}
            Err(error) => {
                eprintln!("[kumu-mcp] stdin read error: {error}");
                return 1;
            }
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Some(response) = handle_json_line(trimmed)
            && (writeln!(writer, "{response}")
                .and_then(|()| writer.flush())
                .is_err())
        {
            return 1;
        }
    }
}

/// Process one newline-delimited JSON-RPC 2.0 message.
///
/// Returns `None` for notifications (messages without `id`).
pub(crate) fn handle_json_line(raw: &str) -> Option<Value> {
    let parsed: Value = match serde_json::from_str(raw) {
        Ok(value) => value,
        Err(error) => {
            return Some(jsonrpc_error(
                Value::Null,
                -32700,
                &format!("Parse error: {error}"),
            ));
        }
    };

    // MCP 2025-06-18+ removed JSON-RPC batching.
    if parsed.is_array() {
        return Some(jsonrpc_error(
            Value::Null,
            -32600,
            "Invalid Request: JSON-RPC batching is not supported by MCP",
        ));
    }

    let Some(obj) = parsed.as_object() else {
        return Some(jsonrpc_error(
            Value::Null,
            -32600,
            "Invalid Request: expected a JSON object",
        ));
    };

    if obj.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
        let id = obj.get("id").cloned().unwrap_or(Value::Null);
        return Some(jsonrpc_error(
            id,
            -32600,
            "Invalid Request: jsonrpc must be \"2.0\"",
        ));
    }

    let id = obj.get("id").cloned();
    let Some(method) = obj.get("method").and_then(Value::as_str) else {
        // Response or malformed object without method; ignore if notification-shaped.
        return id.map(|id| jsonrpc_error(id, -32600, "Invalid Request: missing method"));
    };

    // Notifications (no `id`) never receive a JSON-RPC response.
    let id = id?;
    let params = obj.get("params").cloned().unwrap_or_else(|| json!({}));

    match method {
        "initialize" => Some(jsonrpc_ok(id, handle_initialize(&params))),
        "ping" => Some(jsonrpc_ok(id, json!({}))),
        "tools/list" => Some(jsonrpc_ok(id, json!({ "tools": [] }))),
        "tools/call" => Some(jsonrpc_ok(id, tool_err(RETIRED_NOTICE))),
        other => Some(jsonrpc_error(
            id,
            -32601,
            &format!("Method not found: {other}"),
        )),
    }
}

fn handle_initialize(params: &Value) -> Value {
    let requested = params.get("protocolVersion").and_then(Value::as_str);
    let negotiated = requested
        .filter(|v| SUPPORTED_VERSIONS.contains(v))
        .unwrap_or(LATEST_PROTOCOL_VERSION);
    json!({
        "protocolVersion": negotiated,
        "capabilities": {
            "tools": {
                "listChanged": false
            }
        },
        "serverInfo": {
            "name": "kumu",
            "title": "Kumu",
            "version": env!("CARGO_PKG_VERSION"),
            "description": "retired MCP server; Kumu's tools are the kumu CLI and Skills"
        }
    })
}

fn jsonrpc_ok(id: Value, result: Value) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": result
    })
}

fn jsonrpc_error(id: Value, code: i64, message: &str) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": {
            "code": code,
            "message": message
        }
    })
}

fn tool_err(message: impl Into<String>) -> Value {
    json!({
        "content": [{ "type": "text", "text": message.into() }],
        "isError": true
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stale_client_gets_no_tools_and_a_pointer_to_the_cli() {
        let init = handle_json_line(
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{}}}"#,
        )
        .expect("init reply");
        assert_eq!(init["result"]["protocolVersion"], "2025-11-25");
        assert!(init["result"].get("instructions").is_none());

        let list = handle_json_line(r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#)
            .expect("tools/list reply");
        assert_eq!(list["result"]["tools"], json!([]));

        let call = handle_json_line(
            r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"pane_list","arguments":{}}}"#,
        )
        .expect("tools/call reply");
        assert_eq!(call["result"]["isError"], true);
        let text = call["result"]["content"][0]["text"].as_str().expect("text");
        assert!(text.contains("kumu integration install"), "{text}");
    }

    #[test]
    fn notifications_get_no_reply_and_batches_are_rejected() {
        assert!(
            handle_json_line(r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#).is_none()
        );

        let batch =
            handle_json_line(r#"[{"jsonrpc":"2.0","id":1,"method":"ping"}]"#).expect("batch error");
        assert_eq!(batch["error"]["code"], -32600);
    }
}

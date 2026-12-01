//! Cleanup for the MCP registrations older Kumu versions wrote.
//!
//! Kumu's tools are the `kumu` CLI plus the `kumu-panes` / `kumu-artifacts`
//! skills (see `docs/agent-tools-cli-only.md`); nothing is registered any more.
//! But a config that still starts `~/.kumu/bin/kumu-mcp` makes every agent
//! session log a failing server, so upgrading removes both the entry and the
//! wrapper:
//!
//! - Claude Code: `~/.claude.json` (`mcpServers.kumu`)
//! - Cursor CLI:  `~/.cursor/mcp.json` (`mcpServers.kumu`)
//! - Antigravity: `~/.gemini/antigravity/mcp_config.json` (`mcpServers.kumu`)
//! - OpenCode:    `~/.config/opencode/opencode.json` (`mcp.kumu`)
//! - Grok Build:  `~/.grok/mcp.json` (`mcpServers.kumu`)
//! - Codex:       `~/.codex/config.toml` (`[mcp_servers.kumu]`)
//!
//! Only an entry whose command is Kumu's own wrapper is touched. A server the
//! user wrote themselves under the same name is left exactly where it is.

use std::io::{self, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use jsonc_parser::ParseOptions;
use jsonc_parser::cst::CstRootNode;
use serde_json::{Value, json};

use super::hooks::temporary_path;
use super::{Status, non_empty_env_path};

const MCP_SERVER_KEY: &str = "kumu";

/// Agents whose config used to hold a Kumu MCP registration.
pub const MCP_AGENTS: [&str; 6] = ["claude", "codex", "cursor", "agy", "opencode", "grok"];

pub fn mcp_agents() -> &'static [&'static str] {
    &MCP_AGENTS
}

pub fn supports_mcp(agent: &str) -> bool {
    MCP_AGENTS.contains(&agent)
}

fn home_dir() -> io::Result<PathBuf> {
    crate::db::db_path()
        .parent()
        .and_then(Path::parent)
        .filter(|path| path.is_absolute())
        .map(Path::to_path_buf)
        .ok_or_else(|| io::Error::other("无法确定用户主目录（HOME 未设置）"))
}

/// Where the retired wrapper lives (`~/.kumu/bin/kumu-mcp`).
pub fn mcp_wrapper_path() -> io::Result<PathBuf> {
    Ok(home_dir()?.join(".kumu/bin/kumu-mcp"))
}

/// Whether a command string is the retired wrapper, by path rather than by
/// name: a user's own `kumu-mcp` elsewhere is none of Kumu's business.
fn points_at_wrapper(command: &str, wrapper: &str) -> bool {
    command == wrapper || command.ends_with("/.kumu/bin/kumu-mcp")
}

fn config_path(agent: &str) -> io::Result<PathBuf> {
    let home = home_dir()?;
    let path = match agent {
        "claude" => home.join(".claude.json"),
        "codex" => non_empty_env_path("CODEX_HOME")
            .unwrap_or_else(|| home.join(".codex"))
            .join("config.toml"),
        "cursor" => non_empty_env_path("CURSOR_CONFIG_DIR")
            .or_else(|| non_empty_env_path("XDG_CONFIG_HOME").map(|p| p.join("cursor")))
            .unwrap_or_else(|| home.join(".cursor"))
            .join("mcp.json"),
        "agy" => home.join(".gemini/antigravity/mcp_config.json"),
        "opencode" => non_empty_env_path("XDG_CONFIG_HOME")
            .unwrap_or_else(|| home.join(".config"))
            .join("opencode/opencode.json"),
        "grok" => home.join(".grok/mcp.json"),
        _ => return Err(io::Error::other("不支持该 Agent 的 MCP 清理")),
    };
    Ok(path)
}

pub fn mcp_status(agent: &str) -> io::Result<Status> {
    if !supports_mcp(agent) {
        return Ok(Status::Missing);
    }
    let wrapper = mcp_wrapper_path()?;
    let wrapper_str = wrapper.to_string_lossy();
    let path = config_path(agent)?;
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Status::Missing),
        Err(error) => return Err(error),
    };
    if agent == "codex" {
        return Ok(codex_toml_status(&text, &wrapper_str));
    }
    let root = CstRootNode::parse(&text, &ParseOptions::default()).map_err(io::Error::other)?;
    let value = root
        .to_serde_value()
        .ok_or_else(|| io::Error::other("无效的 MCP 配置文件"))?;
    Ok(json_mcp_status(&value, agent, &wrapper_str))
}

pub fn uninstall_mcp(agent: &str) -> io::Result<()> {
    if !supports_mcp(agent) {
        return Ok(());
    }
    let wrapper = mcp_wrapper_path()?;
    let wrapper_str = wrapper.to_string_lossy();
    let path = config_path(agent)?;
    if !path.exists() {
        return Ok(());
    }
    let updated = if agent == "codex" {
        let text = std::fs::read_to_string(&path)?;
        edit_codex_toml(&text, &wrapper_str)
    } else {
        let text = std::fs::read_to_string(&path)?;
        edit_json_mcp(&text, agent, &wrapper_str)?
    };
    write_if_changed(&path, &updated)
}

/// Delete the retired `kumu-mcp` wrapper once no agent config references it.
///
/// A config that cannot be read counts as a reference: leaving a dead script is
/// less damaging than deleting one that is still pointed at.
pub fn remove_mcp_wrapper_if_unused() {
    let still_used = mcp_agents()
        .iter()
        .any(|agent| !matches!(mcp_status(agent), Ok(Status::Missing)));
    if !still_used {
        remove_mcp_wrapper();
    }
}

fn remove_mcp_wrapper() {
    if let Ok(path) = mcp_wrapper_path() {
        match std::fs::remove_file(&path) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => eprintln!("[agent] 删除 kumu-mcp 包装脚本失败：{error}"),
        }
    }
}

fn write_if_changed(path: &Path, updated: &str) -> io::Result<()> {
    if std::fs::read_to_string(path).ok().as_deref() == Some(updated) {
        return Ok(());
    }
    let target = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let mode = std::fs::metadata(&target)
        .ok()
        .map(|m| {
            use std::os::unix::fs::PermissionsExt;
            m.permissions().mode() & 0o777
        })
        .unwrap_or(0o600);
    if let Some(parent) = target.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let tmp = temporary_path(&target);
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(mode)
        .open(&tmp)?;
    let result = (|| {
        file.write_all(updated.as_bytes())?;
        file.sync_all()?;
        std::fs::rename(&tmp, &target)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

fn mcp_parent_key(agent: &str) -> &'static str {
    if agent == "opencode" {
        "mcp"
    } else {
        "mcpServers"
    }
}

fn mcp_entry_value(agent: &str, wrapper: &str) -> Value {
    match agent {
        "opencode" => json!({
            "type": "local",
            "command": [wrapper],
            "enabled": true
        }),
        "claude" => json!({
            "type": "stdio",
            "command": wrapper,
            "args": []
        }),
        _ => json!({
            "command": wrapper,
            "args": []
        }),
    }
}

fn entry_command(entry: &Value, agent: &str) -> Option<String> {
    match agent {
        "opencode" => entry
            .get("command")
            .and_then(Value::as_array)
            .and_then(|command| command.first())
            .and_then(Value::as_str)
            .map(str::to_string),
        _ => entry
            .get("command")
            .and_then(Value::as_str)
            .map(str::to_string),
    }
}

/// Whether the entry is Kumu's: same name *and* pointing at the wrapper. A
/// same-named server with a different command is someone else's.
fn is_kumu_entry(entry: &Value, agent: &str, wrapper: &str) -> bool {
    entry_command(entry, agent).is_some_and(|command| points_at_wrapper(&command, wrapper))
}

fn json_mcp_status(root: &Value, agent: &str, wrapper: &str) -> Status {
    let Some(entry) = root
        .get(mcp_parent_key(agent))
        .and_then(|servers| servers.get(MCP_SERVER_KEY))
    else {
        return Status::Missing;
    };
    if !is_kumu_entry(entry, agent, wrapper) {
        return Status::Missing;
    }
    if *entry == mcp_entry_value(agent, wrapper) {
        Status::Registered
    } else {
        Status::NeedsRepair
    }
}

/// Remove Kumu's `mcpServers.kumu` entry, keeping the file's comments, other
/// servers and formatting.
pub(super) fn edit_json_mcp(text: &str, agent: &str, wrapper: &str) -> io::Result<String> {
    let root = CstRootNode::parse(text, &ParseOptions::default()).map_err(io::Error::other)?;
    let object = root
        .object_value()
        .ok_or_else(|| io::Error::other("MCP 配置必须是 JSON 对象，未覆盖原文件"))?;
    let parent_key = mcp_parent_key(agent);
    let Some(servers) = object.object_value(parent_key) else {
        return Ok(text.to_string());
    };
    let Some(prop) = servers.get(MCP_SERVER_KEY) else {
        return Ok(text.to_string());
    };
    let ours = prop
        .to_serde_value()
        .is_some_and(|entry| is_kumu_entry(&entry, agent, wrapper));
    if !ours {
        return Ok(text.to_string());
    }
    prop.remove();
    if servers.properties().is_empty()
        && let Some(parent_prop) = object.get(parent_key)
    {
        parent_prop.remove();
    }
    Ok(root.to_string())
}

fn codex_toml_status(text: &str, wrapper: &str) -> Status {
    match codex_toml_section(text, wrapper) {
        None => Status::Missing,
        // The section exists but names another command: not Kumu's to remove.
        Some(false) => Status::Missing,
        Some(true) => Status::NeedsRepair,
    }
}

/// Whether `[mcp_servers.kumu]` is present and points at the wrapper.
/// `None` means there is no such section at all.
fn codex_toml_section(text: &str, wrapper: &str) -> Option<bool> {
    let mut in_section = false;
    let mut found = false;
    let mut points_at_kumu = None;
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            in_section = trimmed == "[mcp_servers.kumu]";
            found |= in_section;
            continue;
        }
        if in_section
            && let Some(rest) = trimmed.strip_prefix("command")
            && let Some(value) = rest.trim_start().strip_prefix('=')
        {
            let cleaned = value.trim().trim_matches('"').trim_matches('\'');
            points_at_kumu = Some(points_at_wrapper(cleaned, wrapper));
        }
    }
    if !found {
        return None;
    }
    Some(points_at_kumu.unwrap_or(false))
}

/// Drop Kumu's `[mcp_servers.kumu]` section, keeping every other table.
pub(super) fn edit_codex_toml(text: &str, wrapper: &str) -> String {
    if codex_toml_section(text, wrapper) != Some(true) {
        return text.to_string();
    }
    let mut kept: Vec<&str> = Vec::new();
    let mut skipping = false;
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            skipping = trimmed == "[mcp_servers.kumu]";
            if skipping {
                continue;
            }
        }
        if !skipping {
            kept.push(line);
        }
    }
    while kept.last().is_some_and(|line| line.trim().is_empty()) {
        kept.pop();
    }
    if kept.is_empty() {
        return String::new();
    }
    let mut out = kept.join("\n");
    out.push('\n');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const WRAPPER: &str = "/Users/me/.kumu/bin/kumu-mcp";

    #[test]
    fn json_cleanup_keeps_comments_and_other_servers() {
        let original = r#"{
  // User comment
  "mcpServers": {
    "kumu": { "type": "stdio", "command": "/Users/me/.kumu/bin/kumu-mcp", "args": [] },
    "other": { "command": "npx", "args": ["-y", "other"] }
  }
}
"#;
        let removed = edit_json_mcp(original, "claude", WRAPPER).expect("remove");
        assert!(removed.contains("// User comment"), "{removed}");
        assert!(removed.contains("\"other\""), "{removed}");
        assert!(!removed.contains(WRAPPER), "{removed}");

        let parsed = CstRootNode::parse(&removed, &ParseOptions::default())
            .expect("jsonc")
            .to_serde_value()
            .expect("value");
        assert_eq!(json_mcp_status(&parsed, "claude", WRAPPER), Status::Missing);
    }

    #[test]
    fn a_same_named_server_with_another_command_is_left_alone() {
        let original = r#"{"mcpServers":{"kumu":{"command":"/opt/other/kumu"}}}"#;
        assert_eq!(
            edit_json_mcp(original, "claude", WRAPPER).expect("no-op"),
            original
        );
        let parsed = CstRootNode::parse(original, &ParseOptions::default())
            .expect("jsonc")
            .to_serde_value();
        assert_eq!(
            json_mcp_status(&parsed.expect("value"), "claude", WRAPPER),
            Status::Missing
        );
    }

    #[test]
    fn codex_cleanup_keeps_the_rest_of_the_file() {
        let original = "# keep me\nmodel = \"gpt-5\"\n\n[mcp_servers.kumu]\ncommand = \"/Users/me/.kumu/bin/kumu-mcp\"\n\n[mcp_servers.other]\ncommand = \"other\"\n";
        assert_eq!(codex_toml_status(original, WRAPPER), Status::NeedsRepair);
        let removed = edit_codex_toml(original, WRAPPER);
        assert!(removed.contains("# keep me"), "{removed}");
        assert!(removed.contains("[mcp_servers.other]"), "{removed}");
        assert!(!removed.contains("[mcp_servers.kumu]"), "{removed}");
        assert_eq!(codex_toml_status(&removed, WRAPPER), Status::Missing);
    }

    #[test]
    fn codex_cleanup_ignores_a_same_named_section_from_another_tool() {
        let original = "[mcp_servers.kumu]\ncommand = \"/opt/other/kumu\"\n";
        assert_eq!(edit_codex_toml(original, WRAPPER), original);
    }
}

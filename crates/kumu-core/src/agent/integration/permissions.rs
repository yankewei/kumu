//! Claude Code's `permissions.allow` list: which `kumu` commands may run
//! without a confirmation.
//!
//! The skills tell an agent to drive Kumu over the CLI, and every Bash call
//! would otherwise ask the user first. A word list is the only portable way to
//! say "reading a pane is fine, typing into one is not", so Kumu writes the
//! rules itself instead of asking every user to hand-edit JSON.
//!
//! Only Claude Code is managed: Codex and friends gate the whole shell channel
//! rather than individual commands, so there is nothing per-command to write.

use std::path::{Path, PathBuf};

use jsonc_parser::ParseOptions;
use jsonc_parser::cst::CstRootNode;

use super::Status;
use super::hooks::edit_config_file;

/// Commands with no arguments that may run silently.
const ALLOW_EXACT: [&str; 1] = ["kumu panes"];

/// Command prefixes that may run silently: reading and waiting never change
/// anything, and a split starts an agent that still has to be asked to do work.
///
/// Deliberately absent: `pane send`, `pane close`, `artifact open`,
/// `artifact remove` — those act on the user's screen or delete their files.
const ALLOW_PREFIX: [&str; 7] = [
    "kumu pane read",
    "kumu pane scroll",
    "kumu pane split",
    "kumu pane wait",
    "kumu artifact publish",
    "kumu artifact list",
    "kumu artifact path",
];

/// The agents whose per-command allowlist Kumu can manage.
pub fn permissions_supported(agent: &str) -> bool {
    agent == "claude"
}

/// The `Bash(...)` rules Kumu owns, in the order they are written.
pub fn rules() -> Vec<String> {
    let mut rules: Vec<String> = ALLOW_EXACT
        .iter()
        .map(|command| format!("Bash({command})"))
        .collect();
    rules.extend(
        ALLOW_PREFIX
            .iter()
            .map(|command| format!("Bash({command}:*)")),
    );
    rules
}

fn settings_path(agent: &str) -> PathBuf {
    let db = crate::db::db_path();
    let home = db
        .parent()
        .and_then(Path::parent)
        .filter(|path| path.is_absolute())
        .unwrap_or_else(|| Path::new("/"));
    let dir = match agent {
        "claude" => {
            super::non_empty_env_path("CLAUDE_CONFIG_DIR").unwrap_or_else(|| home.join(".claude"))
        }
        _ => home.join(".claude"),
    };
    dir.join("settings.json")
}

pub fn permissions_status(agent: &str) -> std::io::Result<Status> {
    if !permissions_supported(agent) {
        return Ok(Status::Missing);
    }
    let path = settings_path(agent);
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Status::Missing),
        Err(error) => return Err(error),
    };
    let allowed = allowed_rules(&text)?;
    // Claude Code writes the space form (`Bash(kumu pane read *)`) when the user
    // approves a prompt, and `:*` means the same thing, so compare either way.
    if rules()
        .iter()
        .all(|rule| allowed.iter().any(|have| same_rule(have, rule)))
    {
        return Ok(Status::Registered);
    }
    if allowed.iter().any(|rule| is_kumu_rule(rule)) {
        return Ok(Status::NeedsRepair);
    }
    Ok(Status::Missing)
}

pub fn install_permissions(agent: &str) -> std::io::Result<()> {
    if !permissions_supported(agent) {
        return Ok(());
    }
    edit(agent, false)
}

pub fn uninstall_permissions(agent: &str) -> std::io::Result<()> {
    if !permissions_supported(agent) {
        return Ok(());
    }
    edit(agent, true)
}

fn edit(agent: &str, remove: bool) -> std::io::Result<()> {
    let path = settings_path(agent);
    edit_config_file(&path, |original| {
        if remove && original.is_none() {
            return Ok(None);
        }
        let updated = edit_permissions(original.unwrap_or("{\n}\n"), remove)?;
        Ok((original != Some(updated.as_str())).then_some(updated))
    })
}

/// Read `permissions.allow` without rewriting anything.
fn allowed_rules(text: &str) -> std::io::Result<Vec<String>> {
    let root = CstRootNode::parse(text, &ParseOptions::default()).map_err(std::io::Error::other)?;
    let Some(value) = root.to_serde_value() else {
        return Ok(Vec::new());
    };
    Ok(value
        .get("permissions")
        .and_then(|permissions| permissions.get("allow"))
        .and_then(|allow| allow.as_array())
        .map(|allow| {
            allow
                .iter()
                .filter_map(|entry| entry.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default())
}

fn is_kumu_rule(rule: &str) -> bool {
    rule.starts_with("Bash(kumu ") || rule == "Bash(kumu)"
}

/// `Bash(cmd:*)` and `Bash(cmd *)` are the same rule to Claude Code: one is the
/// dialog's spelling, the other is what this installer writes.
fn same_rule(left: &str, right: &str) -> bool {
    fn normalize(rule: &str) -> String {
        rule.replace(":*)", " *)")
    }
    normalize(left) == normalize(right)
}

/// Add or remove Kumu's rules, leaving every other entry (and the file's
/// formatting) exactly as the user left it.
pub(super) fn edit_permissions(text: &str, remove: bool) -> std::io::Result<String> {
    let root = CstRootNode::parse(text, &ParseOptions::default()).map_err(std::io::Error::other)?;
    let object = root
        .object_value()
        .ok_or_else(|| std::io::Error::other("配置必须是 JSON 对象，未覆盖原文件"))?;
    let managed = rules();

    if remove {
        let Some(permissions) = object.object_value("permissions") else {
            return Ok(text.into());
        };
        let Some(allow) = permissions
            .get("allow")
            .and_then(|property| property.value())
            .and_then(|value| value.as_array())
        else {
            return Ok(text.into());
        };
        let mut removed = false;
        for element in allow.elements() {
            let is_ours = element
                .to_serde_value()
                .and_then(|value| value.as_str().map(is_kumu_rule))
                .unwrap_or(false);
            if is_ours {
                element.remove();
                removed = true;
            }
        }
        if !removed {
            return Ok(text.into());
        }
        // Leave the sibling keys (deny, ask, defaultMode) alone; only an empty
        // `allow` that Kumu itself emptied goes away, and then an empty
        // `permissions` object too so the file matches what the user had.
        if allow.elements().is_empty()
            && let Some(property) = permissions.get("allow")
        {
            property.remove();
        }
        if permissions.properties().is_empty()
            && let Some(property) = object.get("permissions")
        {
            property.remove();
        }
        return Ok(root.to_string());
    }

    let permissions = object
        .object_value_or_create("permissions")
        .ok_or_else(|| std::io::Error::other("permissions 必须是对象，未覆盖原文件"))?;
    let allow = permissions
        .array_value_or_create("allow")
        .ok_or_else(|| std::io::Error::other("permissions.allow 必须是数组，未覆盖原文件"))?;
    let existing: Vec<String> = allow
        .elements()
        .iter()
        .filter_map(|element| {
            element
                .to_serde_value()
                .and_then(|value| value.as_str().map(str::to_string))
        })
        .collect();
    let mut added = false;
    for rule in managed {
        if !existing.contains(&rule) {
            allow.append(jsonc_parser::cst::CstInputValue::String(rule));
            added = true;
        }
    }
    if !added {
        return Ok(text.into());
    }
    Ok(root.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn install_adds_only_the_safe_commands_and_stays_idempotent() {
        let once = edit_permissions("{\"theme\":\"dark\"}\n", false).expect("install");
        assert!(once.contains("\"Bash(kumu panes)\""), "{once}");
        assert!(once.contains("\"Bash(kumu pane read:*)\""), "{once}");
        assert!(once.contains("\"Bash(kumu pane wait:*)\""), "{once}");
        // Never silently allow typing into a pane, closing one, or deleting.
        assert!(!once.contains("pane send"), "{once}");
        assert!(!once.contains("pane close"), "{once}");
        assert!(!once.contains("artifact remove"), "{once}");
        // The user's own settings survive.
        assert!(once.contains("\"theme\""), "{once}");

        let twice = edit_permissions(&once, false).expect("repair");
        assert_eq!(twice, once);
    }

    #[test]
    fn a_rule_the_user_approved_by_hand_counts_as_installed() {
        // The permission dialog spells the wildcard with a space instead of `:*`.
        let text = "{\"permissions\":{\"allow\":[\"Bash(kumu panes)\",\"Bash(kumu pane read *)\",\"Bash(kumu pane scroll *)\",\"Bash(kumu pane split *)\",\"Bash(kumu pane wait *)\",\"Bash(kumu artifact publish *)\",\"Bash(kumu artifact list *)\",\"Bash(kumu artifact path *)\"]}}\n";
        let parsed = allowed_rules(text).expect("parse");
        assert!(
            rules()
                .iter()
                .all(|rule| parsed.iter().any(|have| same_rule(have, rule))),
            "{parsed:?}"
        );
    }

    #[test]
    fn install_keeps_entries_the_user_already_had() {
        let text = "{\"permissions\":{\"allow\":[\"Bash(npm run test:*)\"]}}\n";
        let updated = edit_permissions(text, false).expect("install");
        assert!(updated.contains("Bash(npm run test:*)"), "{updated}");
        assert!(updated.contains("Bash(kumu panes)"), "{updated}");
    }

    #[test]
    fn uninstall_removes_kumu_rules_and_keeps_everything_else() {
        let text = "{\"permissions\":{\"deny\":[\"Bash(rm -rf:*)\"],\"allow\":[\"Bash(kumu panes)\",\"Bash(npm run test:*)\",\"Bash(kumu pane read:*)\"]}}\n";
        let updated = edit_permissions(text, true).expect("uninstall");
        assert!(!updated.contains("kumu"), "{updated}");
        assert!(updated.contains("Bash(npm run test:*)"), "{updated}");
        assert!(updated.contains("Bash(rm -rf:*)"), "{updated}");
    }

    #[test]
    fn uninstall_drops_an_allow_list_kumu_emptied() {
        let text = "{\"permissions\":{\"allow\":[\"Bash(kumu panes)\"]}}\n";
        let updated = edit_permissions(text, true).expect("uninstall");
        assert!(!updated.contains("permissions"), "{updated}");
    }

    #[test]
    fn uninstall_keeps_a_permissions_object_with_other_keys() {
        let text =
            "{\"permissions\":{\"deny\":[\"Bash(rm -rf:*)\"],\"allow\":[\"Bash(kumu panes)\"]}}\n";
        let updated = edit_permissions(text, true).expect("uninstall");
        assert!(updated.contains("\"deny\""), "{updated}");
        assert!(!updated.contains("allow"), "{updated}");
    }

    #[test]
    fn uninstall_on_a_file_without_kumu_rules_changes_nothing() {
        let text = "{\"permissions\":{\"allow\":[\"Bash(npm ci)\"]}}\n";
        assert_eq!(edit_permissions(text, true).expect("uninstall"), text);
    }
}

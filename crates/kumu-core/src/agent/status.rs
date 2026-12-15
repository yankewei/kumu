//! Agent status and title signals carried over the terminal's OSC 777 channel.
//!
//! They travel as notification-shaped OSCs so every hook and native extension
//! reuses the same transport:
//! - `\x1b]777;notify;<agent>;kumu-status:<running|waiting|waiting:permission|waiting:input|completed|failed|resume|idle|exited>\x07`
//! - `\x1b]777;notify;<agent>;kumu-title:<session title>\x07`
//! - `\x1b]777;notify;<agent>;kumu-title:prompt:<first prompt>\x07`

use serde::{Deserialize, Serialize};

/// Marks a notification-shaped OSC as an agent status update rather than a
/// user-facing alert.
pub const STATUS_PREFIX: &str = "kumu-status:";

/// Marks a notification-shaped OSC as an agent session or task title update.
pub const TITLE_PREFIX: &str = "kumu-title:";

/// Sub-prefix under [`TITLE_PREFIX`] for a first-prompt fallback title (does
/// not overwrite an existing session or prompt title for the same conversation).
pub const TITLE_PROMPT_PREFIX: &str = "prompt:";

/// Maximum length kept for a reported or OSC task title.
const MAX_TITLE_CHARS: usize = 160;

/// The four active states an agent reports. An alive agent without one of these
/// is idle (shown in the sidebar list, hidden in the pane header and tab bar).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AgentState {
    Running,
    Waiting,
    Completed,
    Failed,
}

impl AgentState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Running => "running",
            Self::Waiting => "waiting",
            Self::Completed => "completed",
            Self::Failed => "failed",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "running" => Some(Self::Running),
            "waiting" => Some(Self::Waiting),
            "completed" => Some(Self::Completed),
            "failed" => Some(Self::Failed),
            _ => None,
        }
    }

    /// The order agents are listed in: waiting first, completed last (idle
    /// sits below completed at priority 4).
    pub fn priority(self) -> u8 {
        match self {
            Self::Waiting => 0,
            Self::Failed => 1,
            Self::Running => 2,
            Self::Completed => 3,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Running => "运行中",
            Self::Waiting => "等待输入",
            Self::Completed => "已完成",
            Self::Failed => "执行失败",
        }
    }
}

/// Which transport reported an agent status update.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StatusSource {
    /// Terminal-native OSC 7501 Program Status Protocol.
    Osc7501,
    /// Kumu's registered external hooks or in-process extensions (`OSC 777`).
    Integration,
}

/// Why a waiting agent needs the user's attention.
///
/// Protocol v1 distinguishes only `permission` (tool/action approval) and
/// `input` (questions, forms, or interactive prompts; OSC 7501 `Auth` blocks
/// also fold into `input`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Deserialize, Serialize)]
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

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "permission" => Some(Self::Permission),
            "input" => Some(Self::Input),
            _ => None,
        }
    }
}

/// Wire-level status signal sent on `kumu-status:`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StatusSignal {
    Active(AgentState),
    /// Agent is waiting on the user for a specific kind of attention
    /// (`waiting:permission` or `waiting:input`).
    Waiting(AttentionKind),
    /// Only moves a `Waiting` agent back to `Running` (e.g. after a permission
    /// approval or question answer), without disturbing other states.
    Resume,
    /// Returns the agent to the idle state (e.g. after user cancellation) while
    /// keeping the live agent in the sidebar list.
    Idle,
    /// Marks an agent running inside a shell pane as exited so it leaves the
    /// sidebar list immediately.
    Exited,
}

impl StatusSignal {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Active(state) => state.as_str(),
            Self::Waiting(AttentionKind::Permission) => "waiting:permission",
            Self::Waiting(AttentionKind::Input) => "waiting:input",
            Self::Resume => "resume",
            Self::Idle => "idle",
            Self::Exited => "exited",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "resume" => Some(Self::Resume),
            "idle" => Some(Self::Idle),
            "exited" => Some(Self::Exited),
            other => {
                if let Some(kind) = other
                    .strip_prefix("waiting:")
                    .and_then(AttentionKind::parse)
                {
                    return Some(Self::Waiting(kind));
                }
                AgentState::parse(other).map(Self::Active)
            }
        }
    }
}

/// Normalize a title reported via `kumu-title:` or a hook prompt payload.
///
/// Takes the first non-empty line, strips control characters and OSC field
/// delimiters (`;`), collapses whitespace, and optionally skips slash commands.
pub fn clean_reported_title(raw: &str, skip_slash: bool) -> Option<String> {
    let line = raw
        .lines()
        .map(|line| {
            let stripped: String = line
                .chars()
                .filter(|ch| !ch.is_control() && *ch != ';')
                .collect();
            stripped.split_whitespace().collect::<Vec<_>>().join(" ")
        })
        .find(|line| !line.is_empty())?;
    if skip_slash && line.starts_with('/') {
        return None;
    }
    Some(line.chars().take(MAX_TITLE_CHARS).collect())
}

/// Normalize a session title reported on `kumu-title:` and reject generic
/// placeholders such as a fresh OpenCode conversation's `New session`.
pub fn clean_session_title(raw: &str) -> Option<String> {
    let title = clean_reported_title(raw, false)?;
    (!is_placeholder_title(&title)).then_some(title)
}

/// Extract a usable session title from a terminal's OSC 0/2 window title,
/// discarding generic program names, paths, placeholders, and transient
/// spinner/status prefixes.
pub fn clean_osc_title(raw: &str, agent: &str) -> Option<String> {
    let joined = crate::term::shown_title(raw);
    if joined.is_empty()
        || joined == "."
        || is_path_title(&joined)
        || is_user_host_title(&joined)
        || is_generic_title(&joined, agent)
    {
        return None;
    }
    Some(joined.chars().take(MAX_TITLE_CHARS).collect())
}

fn is_path_title(title: &str) -> bool {
    if title.starts_with('/') || title.starts_with('~') {
        return true;
    }
    let mut chars = title.chars();
    matches!(
        (chars.next(), chars.next(), chars.next()),
        (Some(drive), Some(':'), Some('\\' | '/')) if drive.is_ascii_alphabetic()
    )
}

/// Reject a window title that is only `user@host` / `user@host:path`.
/// Titles such as `Fix @scope/pkg` or `@mention` are ordinary task names.
fn is_user_host_title(title: &str) -> bool {
    if title.chars().any(char::is_whitespace) {
        return false;
    }
    let host = title.split(':').next().unwrap_or(title);
    let Some((user, host)) = host.split_once('@') else {
        return false;
    };
    let allowed = |part: &str| {
        !part.is_empty()
            && part
                .chars()
                .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '-' | '_'))
    };
    allowed(user) && allowed(host)
}

fn is_placeholder_title(title: &str) -> bool {
    let lower = title.trim().to_ascii_lowercase();
    lower == "new session"
        || lower.starts_with("new session -")
        || lower == "new chat"
        || lower == "untitled"
        || lower == "untitled session"
        || matches!(title.trim(), "新会话" | "新对话" | "未命名会话")
}

fn is_generic_title(title: &str, agent: &str) -> bool {
    if is_placeholder_title(title) {
        return true;
    }
    let lower = title.to_ascii_lowercase();
    if !agent.is_empty() && lower == agent.to_ascii_lowercase() {
        return true;
    }
    if super::id_for(title).is_some() {
        return true;
    }
    matches!(
        lower.as_str(),
        "zsh"
            | "bash"
            | "fish"
            | "sh"
            | "nu"
            | "node"
            | "bun"
            | "deno"
            | "python"
            | "python3"
            | "antigravity"
            | "terminal"
            | "终端"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signals_round_trip_and_keep_the_design_order() {
        for signal in [
            StatusSignal::Active(AgentState::Running),
            StatusSignal::Active(AgentState::Waiting),
            StatusSignal::Waiting(AttentionKind::Permission),
            StatusSignal::Waiting(AttentionKind::Input),
            StatusSignal::Active(AgentState::Completed),
            StatusSignal::Active(AgentState::Failed),
            StatusSignal::Resume,
            StatusSignal::Idle,
            StatusSignal::Exited,
        ] {
            assert_eq!(StatusSignal::parse(signal.as_str()), Some(signal));
        }
        assert_eq!(StatusSignal::parse("unknown"), None);
        assert_eq!(StatusSignal::parse("waiting:unknown"), None);
        let mut states = [
            AgentState::Completed,
            AgentState::Failed,
            AgentState::Running,
            AgentState::Waiting,
        ];
        states.sort_by_key(|state| state.priority());
        assert_eq!(
            states,
            [
                AgentState::Waiting,
                AgentState::Failed,
                AgentState::Running,
                AgentState::Completed,
            ]
        );
    }

    #[test]
    fn title_cleaners_strip_noise_and_ignore_generic_values() {
        assert_eq!(
            clean_reported_title("  \n  Fix sidebar   status;now  \nsecond line", true).as_deref(),
            Some("Fix sidebar statusnow")
        );
        assert_eq!(clean_reported_title("/model", true), None);
        assert_eq!(
            clean_session_title("Fix sidebar status").as_deref(),
            Some("Fix sidebar status")
        );
        assert_eq!(clean_session_title("New session"), None);
        assert_eq!(clean_session_title("Untitled session"), None);
        assert_eq!(
            clean_osc_title("✳  Implement AgentStatus OSC", "claude").as_deref(),
            Some("Implement AgentStatus OSC")
        );
        assert_eq!(clean_osc_title("⠋ Claude Code", "claude"), None);
        assert_eq!(clean_osc_title("claude-code", "claude"), None);
        assert_eq!(clean_osc_title("~/github/kumu", "codex"), None);
        assert_eq!(clean_osc_title("C:\\src\\api", "codex"), None);
        assert_eq!(clean_osc_title("root@localhost", "claude"), None);
        assert_eq!(clean_osc_title("root@localhost:~/src", "claude"), None);
        assert_eq!(clean_osc_title("New session", "opencode"), None);
        assert_eq!(clean_osc_title("zsh", "claude"), None);
    }

    #[test]
    fn title_cleaner_keeps_agent_authored_titles_but_drops_spinners_and_status_prefixes() {
        let cases = [
            ("[herdr] config", "Claude Code", "[herdr] config"),
            (
                "⠋ [herdr] config | herdr-app",
                "Codex",
                "[herdr] config | herdr-app",
            ),
            (
                "[ ! ] Action Required | [herdr] config | herdr-app",
                "Codex",
                "[herdr] config | herdr-app",
            ),
            ("● [ ! ] Action Required | herdr-app", "Codex", "herdr-app"),
            (
                "✦  [herdr] config (herdr-app)",
                "agy",
                "[herdr] config (herdr-app)",
            ),
            ("◇  Ready (herdr-app)", "agy", "Ready (herdr-app)"),
            ("OC | [herdr] config", "OpenCode", "OC | [herdr] config"),
            (
                "π - [herdr] config - herdr-app",
                "Pi",
                "π - [herdr] config - herdr-app",
            ),
            ("π ⠹ fix the tests", "Pi", "π fix the tests"),
            (
                "⠋ - Thinking - [herdr] config - grok",
                "Grok Build",
                "Thinking - [herdr] config - grok",
            ),
            ("✓ build", "Claude Code", "✓ build"),
            ("🔴 login", "Claude Code", "🔴 login"),
            ("Fix @scope/pkg", "Claude Code", "Fix @scope/pkg"),
            ("@mention deploy", "Claude Code", "@mention deploy"),
        ];
        for (raw, agent, expected) in cases {
            assert_eq!(
                clean_osc_title(raw, agent).as_deref(),
                Some(expected),
                "raw title {raw:?}"
            );
        }
    }
}

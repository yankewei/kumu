//! What a pane runs, and how to bring the same conversation back.
//!
//! A pane is either an interactive shell or one agent's TUI. The agent's
//! conversation outlives the process, so a pane remembers the agent-side
//! session id and turns it into a resume command on the next launch. Only
//! syntax that has been checked against the CLI belongs here; an agent with no
//! known resume flag starts a fresh conversation instead of guessing.

use serde::{Deserialize, Serialize};

use super::executable;

/// Prefix that marks a notification-shaped OSC as an agent session update
/// rather than something to show the user. The payload is
/// `\x1b]777;notify;<agent>;kumu-session:<id>\x07`.
pub const SESSION_PREFIX: &str = "kumu-session:";

/// The launch choice saved with a pane.
///
/// `Shell` is the default and stays out of the saved JSON, so layouts written
/// before agent panes existed keep decoding and re-encoding unchanged.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum PaneLaunch {
    #[default]
    Shell,
    Agent {
        agent: String,
        /// Agent-side conversation id. `None` starts a new one.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        session: Option<String>,
        /// Subdirectory override when the conversation started away from the
        /// project root. Omitted when equal to `project.path`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cwd: Option<String>,
    },
}

impl PaneLaunch {
    pub fn new_agent(agent: impl Into<String>) -> Self {
        Self::Agent {
            agent: agent.into(),
            session: None,
            cwd: None,
        }
    }

    pub fn resume_agent(
        agent: impl Into<String>,
        session: impl Into<String>,
        cwd: Option<String>,
    ) -> Self {
        Self::Agent {
            agent: agent.into(),
            session: Some(session.into()),
            cwd,
        }
    }

    pub fn is_shell(&self) -> bool {
        matches!(self, Self::Shell)
    }

    pub fn cwd_override(&self) -> Option<&str> {
        match self {
            Self::Agent { cwd, .. } => cwd.as_deref(),
            Self::Shell => None,
        }
    }

    /// The agent command this pane runs, or `None` for a shell pane — and for
    /// an agent that cannot be launched here (missing binary, unknown id).
    pub fn agent_command(&self) -> Option<AgentCommand> {
        let Self::Agent { agent, session, .. } = self else {
            return None;
        };
        // An uninstalled agent must not take the pane down: the caller falls
        // back to a shell when there is nothing to run. While the login-shell
        // capture is still running, "not found" only means the version-manager
        // PATH is not known yet — the terminal thread waits for the capture
        // before spawning, so try the launch instead of silently opening a
        // shell in an agent pane.
        if !super::installed(agent) && crate::term::shell_env::settled() {
            return None;
        }
        let extra = parse_extra_args(&crate::db::get_agent_args(agent));
        Some(AgentCommand {
            program: executable(agent)?,
            args: launch_args(agent, session.as_deref(), &extra),
        })
    }

    /// The same pane without a conversation to resume.
    pub fn fresh(self) -> Self {
        match self {
            Self::Agent { agent, cwd, .. } => Self::Agent {
                agent,
                session: None,
                cwd,
            },
            Self::Shell => Self::Shell,
        }
    }
}

/// Normalize a working directory into a compact `PaneLaunch::Agent.cwd`
/// override (`None` when empty or identical to `project_path`).
pub fn normalize_cwd_override(cwd: Option<&str>, project_path: &str) -> Option<String> {
    let raw = cwd?.trim();
    if raw.is_empty() {
        return None;
    }
    let clean_cwd = raw.trim_end_matches('/');
    let clean_proj = project_path.trim().trim_end_matches('/');
    if clean_cwd.is_empty() || clean_cwd == clean_proj {
        None
    } else {
        Some(raw.to_string())
    }
}

/// Whether `agent` supports CLI conversation resumption for `session`.
pub fn can_resume(agent: &str, session: &str) -> bool {
    !resume_args(agent, Some(session)).is_empty()
}

pub struct AgentCommand {
    pub program: String,
    pub args: Vec<String>,
}

/// Split a user-configured CLI argument string into argv tokens, supporting
/// single quotes, double quotes, and backslash escapes while ignoring control
/// characters.
pub fn parse_extra_args(raw: &str) -> Vec<String> {
    let mut args = Vec::new();
    let mut current = String::new();
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;
    let mut has_token = false;

    for ch in raw.chars() {
        if ch.is_control() && !ch.is_whitespace() {
            continue;
        }
        if escaped {
            current.push(ch);
            has_token = true;
            escaped = false;
            continue;
        }
        if in_single {
            if ch == '\'' {
                in_single = false;
            } else {
                current.push(ch);
                has_token = true;
            }
            continue;
        }
        if in_double {
            match ch {
                '"' => in_double = false,
                '\\' => escaped = true,
                _ => {
                    current.push(ch);
                    has_token = true;
                }
            }
            continue;
        }
        match ch {
            '\\' => {
                escaped = true;
                has_token = true;
            }
            '\'' => {
                in_single = true;
                has_token = true;
            }
            '"' => {
                in_double = true;
                has_token = true;
            }
            c if c.is_whitespace() => {
                if has_token {
                    args.push(std::mem::take(&mut current));
                    has_token = false;
                }
            }
            _ => {
                current.push(ch);
                has_token = true;
            }
        }
    }
    if has_token {
        args.push(current);
    }
    args
}

/// Combine user-configured extra flags with the CLI's session resume arguments.
pub fn launch_args(agent: &str, session: Option<&str>, extra: &[String]) -> Vec<String> {
    let mut args = extra.to_vec();
    args.extend(resume_args(agent, session));
    args
}

/// The arguments that start `agent`, resuming `session` when this CLI has a
/// checked resume syntax and the id is well formed.
fn resume_args(agent: &str, session: Option<&str>) -> Vec<String> {
    let Some(id) = session.filter(|id| well_formed(id)) else {
        return Vec::new();
    };
    match agent {
        // Verified against each CLI's `--help` on a machine that has it.
        // Agents missing here (pi, omp, grok) stay unimplemented rather than
        // receive a flag they may not accept.
        "codex" => vec!["resume".into(), id.into()],
        "opencode" => vec!["--session".into(), id.into()],
        "claude" => vec!["--resume".into(), id.into()],
        "cursor" => vec!["--resume".into(), id.into()],
        "agy" => vec!["--conversation".into(), id.into()],
        _ => Vec::new(),
    }
}

/// The launch a pane should remember after `agent` reports it is running
/// `session` there.
///
/// A pane already running this agent takes the newer id. A shell pane is
/// adopted when `adopt_shell` *and* this CLI can resume the id: the picker is
/// not the only way to start an agent, and a session reported from a pane's
/// own PTY is the same evidence as one picked there. Adopting an agent with no
/// resume syntax would only replace the user's shell with a fresh agent.
///
/// `shell_pane` says the live process in the pane is a shell. An agent pane
/// ignores a different agent's report — that is a stale process. A shell pane
/// accepts it, because the report proves the pane now hosts that conversation
/// (the user switched agents).
pub fn session_launch(
    current: Option<&PaneLaunch>,
    agent: &str,
    session: &str,
    cwd: Option<String>,
    adopt_shell: bool,
    shell_pane: bool,
) -> Option<PaneLaunch> {
    let session = clean_session(session)?;
    let inherited_cwd = match current {
        Some(PaneLaunch::Agent { cwd: existing, .. }) => cwd.or_else(|| existing.clone()),
        _ => cwd,
    };
    match current {
        Some(PaneLaunch::Agent { agent: running, .. }) if running == agent => {}
        Some(PaneLaunch::Agent { .. }) if shell_pane => {
            if resume_args(agent, Some(session)).is_empty() {
                return None;
            }
        }
        Some(PaneLaunch::Agent { .. }) => return None,
        Some(PaneLaunch::Shell) | None => {
            if !adopt_shell || resume_args(agent, Some(session)).is_empty() {
                return None;
            }
        }
    }
    Some(PaneLaunch::Agent {
        agent: agent.to_string(),
        session: Some(session.to_string()),
        cwd: inherited_cwd,
    })
}

/// Session ids are agent-generated, but they travel in a terminal escape
/// sequence and become CLI arguments on restart. Require an alphanumeric start
/// (preventing `--flag` option injection), reject path traversal (`..`), and
/// allow only safe identifier characters.
pub fn clean_session(id: &str) -> Option<&str> {
    let bytes = id.as_bytes();
    (!bytes.is_empty()
        && bytes.len() <= 128
        && bytes[0].is_ascii_alphanumeric()
        && !id.contains("..")
        && bytes
            .iter()
            .all(|&b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.')))
    .then_some(id)
}

/// Extract and authenticate a `kumu-session:<token>:<id>` body against the
/// pane's per-process random token.
pub fn authenticated_session<'a>(rest: &'a str, expected_token: &str) -> Option<&'a str> {
    if expected_token.is_empty() {
        return None;
    }
    let (token, session) = rest.split_once(':')?;
    if token.len() != expected_token.len() {
        return None;
    }
    let mut diff = 0u8;
    for (a, b) in token.bytes().zip(expected_token.bytes()) {
        diff |= a ^ b;
    }
    if diff != 0 {
        return None;
    }
    clean_session(session)
}

fn well_formed(id: &str) -> bool {
    clean_session(id).is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn agent(name: &str, session: Option<&str>) -> PaneLaunch {
        PaneLaunch::Agent {
            agent: name.into(),
            session: session.map(str::to_string),
            cwd: None,
        }
    }

    fn args(agent: &str, session: Option<&str>) -> Vec<String> {
        resume_args(agent, session)
    }

    #[test]
    fn resume_syntax_is_per_cli() {
        assert_eq!(args("codex", Some("abc")), ["resume", "abc"]);
        assert_eq!(args("opencode", Some("abc")), ["--session", "abc"]);
        assert_eq!(args("claude", Some("abc")), ["--resume", "abc"]);
        assert_eq!(args("cursor", Some("abc")), ["--resume", "abc"]);
        assert_eq!(args("agy", Some("abc")), ["--conversation", "abc"]);
        assert!(args("grok", Some("abc")).is_empty());
        assert!(args("nope", Some("abc")).is_empty());
    }

    #[test]
    fn a_malformed_or_oversized_id_starts_fresh_instead_of_escaping() {
        assert!(args("codex", Some("a;b")).is_empty());
        assert!(args("codex", Some("a\x07b")).is_empty());
        assert!(args("codex", Some("")).is_empty());
        assert!(args("codex", Some("--dangerously-skip-permissions")).is_empty());
        assert!(args("claude", Some("-r")).is_empty());
        assert!(args("codex", Some("../escape")).is_empty());
        assert!(args("codex", Some(&"a".repeat(129))).is_empty());
        assert_eq!(args("codex", Some("a-b_c.d")), ["resume", "a-b_c.d"]);
        assert_eq!(
            session_launch(
                Some(&agent("codex", Some("ok"))),
                "codex",
                "--yolo",
                None,
                true,
                false
            ),
            None
        );
        assert_eq!(
            session_launch(
                Some(&agent("codex", Some("ok"))),
                "grok",
                "abc",
                None,
                true,
                true
            ),
            None
        );
        assert_eq!(
            authenticated_session("tok123:abc-1", "tok123"),
            Some("abc-1")
        );
        assert_eq!(authenticated_session("wrong:abc-1", "tok123"), None);
        assert_eq!(authenticated_session("abc-1", "tok123"), None);
    }

    #[test]
    fn a_reported_session_updates_a_pane_and_adopts_resumable_shells() {
        let picked = agent("codex", Some("old"));
        assert_eq!(
            session_launch(Some(&picked), "codex", "new", None, true, false),
            Some(agent("codex", Some("new")))
        );
        // An agent started by hand in a shell pane becomes resumable.
        assert_eq!(
            session_launch(
                None,
                "opencode",
                "ses-1",
                Some("/repo/sub".into()),
                true,
                true
            ),
            Some(PaneLaunch::resume_agent(
                "opencode",
                "ses-1",
                Some("/repo/sub".into())
            ))
        );
        assert_eq!(
            session_launch(
                Some(&PaneLaunch::Shell),
                "opencode",
                "ses-1",
                None,
                true,
                true
            ),
            Some(agent("opencode", Some("ses-1")))
        );
        assert_eq!(
            session_launch(None, "opencode", "ses-1", None, false, true),
            None,
            "auto resume off leaves the shell alone"
        );
        assert_eq!(
            session_launch(None, "grok", "ses-1", None, true, true),
            None,
            "an agent with no resume syntax keeps its shell"
        );
        assert_eq!(
            session_launch(
                Some(&agent("grok", Some("old"))),
                "grok",
                "new",
                None,
                true,
                false
            ),
            Some(agent("grok", Some("new"))),
            "a picked pane still records an id its CLI cannot resume"
        );
    }

    #[test]
    fn only_a_shell_pane_may_switch_agents() {
        let picked = agent("opencode", Some("old"));
        assert_eq!(
            session_launch(Some(&picked), "claude", "new", None, true, false),
            None,
            "a stale process must not repurpose an agent pane"
        );
        assert_eq!(
            session_launch(Some(&picked), "claude", "new", None, true, true),
            Some(agent("claude", Some("new"))),
            "the same shell now runs another agent"
        );
        assert_eq!(
            session_launch(Some(&picked), "claude", "new", None, false, true),
            Some(agent("claude", Some("new"))),
            "switching agents does not need the resume setting"
        );
    }

    #[test]
    fn fresh_keeps_the_agent_and_drops_the_conversation() {
        assert_eq!(
            agent("codex", Some("abc")).fresh(),
            agent("codex", None),
            "the pane stays an agent pane"
        );
        assert_eq!(PaneLaunch::Shell.fresh(), PaneLaunch::Shell);
    }

    #[test]
    fn parse_extra_args_handles_quotes_escapes_and_merges_with_resume() {
        assert_eq!(
            parse_extra_args(r#"--model "claude sonnet" --profile 'work dev' --flag\=1"#),
            vec![
                "--model",
                "claude sonnet",
                "--profile",
                "work dev",
                "--flag=1"
            ]
        );
        assert!(parse_extra_args("   \t  ").is_empty());
        let extra = parse_extra_args("--dangerously-skip-permissions");
        assert_eq!(
            launch_args("claude", Some("ses-1"), &extra),
            vec!["--dangerously-skip-permissions", "--resume", "ses-1"]
        );
        assert_eq!(
            launch_args("codex", Some("ses-2"), &parse_extra_args("--full-auto")),
            vec!["--full-auto", "resume", "ses-2"]
        );
    }
}

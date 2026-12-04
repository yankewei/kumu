use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::Duration;

use serde::Serialize;
use serde_json::Value;

use super::cli_pane::{pane_cli, panes_cli};
use super::protocol::{MAX_WAIT_TIMEOUT_SECS, PaneTarget, Request, RequestLine};
use super::{MAX_RESPONSE_BYTES, PID_ENV, REPLY_TIMEOUT, pane_socket_path};

/// The command line a pane's agent runs:
///
/// ```text
/// kumu panes
/// kumu pane read right --history 200 --tail 40
/// kumu pane split right --agent codex --prompt "review the diff"
/// kumu pane send right "review the diff"
/// kumu pane send right - <<'EOF'      # multi-line text, no quoting
/// ```
///
/// `None` means the arguments are not this CLI's, so `main` continues into the
/// app. Anything that matches here exits with the returned code.
pub fn run_cli() -> Option<i32> {
    let mut args = std::env::args().skip(1);
    let first = args.next()?;
    let rest: Vec<String> = args.collect();
    dispatch_cli(&first, &rest)
}

pub(super) fn dispatch_cli(first: &str, rest: &[String]) -> Option<i32> {
    match first {
        "panes" => Some(panes_cli(rest)),
        "pane" => Some(pane_cli(rest)),
        "artifact" => Some(super::cli_artifact::artifact_cli(rest)),
        "integration" => Some(super::cli_integration::integration_cli(rest)),
        // Old agent configs still call `kumu mcp serve`. Answer here instead
        // of falling through to the GUI, which would open a window during an
        // agent session.
        "mcp" => {
            eprintln!(
                "kumu: MCP support was removed; run `kumu integration install` to set up the kumu CLI and skills"
            );
            Some(2)
        }
        "-h" | "--help" | "help" => {
            println!("{USAGE}");
            Some(0)
        }
        "-V" | "--version" | "version" => {
            println!("kumu {}", env!("CARGO_PKG_VERSION"));
            Some(0)
        }
        _ => None,
    }
}

pub(super) const USAGE: &str = "\
usage:
  kumu panes [--json]
  kumu pane read [TARGET] [--history N] [--tail N] [--json]
  kumu pane scroll up|down [TARGET] [--lines N] [--col C] [--row R] [--json]
  kumu pane split right|down --agent <id> [--prompt TEXT] [--json]
  kumu pane send <TARGET> <TEXT...> [--no-enter] [--json]
  kumu pane send <TARGET> -|--stdin [--no-enter] [--json]
  kumu pane key <TARGET> <KEY> [--json]
  kumu pane wait <TARGET> [--timeout SECS] [--next] [--json]
  kumu pane close <TARGET> [--self] [--json]
  kumu artifact <publish|list|path|open|remove> ...   (see kumu artifact --help)
  kumu integration <install|uninstall|status> ...     (see kumu integration --help)

TARGET is a pane id, left/right/up/down (relative to $KUMU_PANE), or focused
(the default). --history N reads N scrollback rows; --tail N keeps the last N
lines of the answer. A split starts an agent in the new pane; its --prompt is
sent once that agent has drawn its own prompt. In send, -- makes everything
after it text, so it may start with a dash; `<TARGET> -` reads the text from
stdin, which is how a heredoc sends multi-line prompts without quoting. wait
blocks until the target agent enters waiting/completed/failed or exits (--next
waits for the next transition).";

pub(super) fn usage_error(message: &str) -> i32 {
    eprintln!("kumu: {message}\n{USAGE}");
    2
}

/// A failure reported to the caller: a stable `kind` plus a human message.
///
/// `kind` mirrors the app's own error kinds (`notAgent`, `refuseSelf`,
/// `agentNotInstalled`, `paneGone`, …), so a skill can branch on it instead of
/// matching English prose.
#[derive(Debug)]
pub(super) struct CliError {
    pub kind: String,
    pub message: String,
}

impl CliError {
    pub(super) fn new(kind: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            kind: kind.into(),
            message: message.into(),
        }
    }
}

impl std::fmt::Display for CliError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.kind, self.message)
    }
}

/// Sort an error from the app into an exit code.
///
/// The split only has to be coarse: an agent reads the first line of stderr
/// (`kumu: <kind>: <message>`) when it wants detail, and needs the exit code to
/// tell "this cannot work from here, tell the user" apart from "that call
/// failed, maybe try another target".
fn exit_code(kind: &str) -> i32 {
    match kind {
        // Not inside a Kumu pane, or the Kumu that started it is gone.
        "unavailable" => 3,
        _ => 1,
    }
}

/// Report an error from the app and return its exit code.
pub(super) fn fail(error: CliError) -> i32 {
    eprintln!("kumu: {}: {}", error.kind, error.message);
    exit_code(&error.kind)
}

pub(super) fn runtime_error(message: &str) -> i32 {
    eprintln!("kumu: {message}");
    1
}

pub(super) fn print_json(value: &impl Serialize) -> i32 {
    match serde_json::to_string(value) {
        Ok(text) => {
            println!("{text}");
            0
        }
        Err(error) => runtime_error(&error.to_string()),
    }
}

/// The caller's own pane id: a direction is relative to it.
pub(super) fn caller_pane() -> Option<u64> {
    std::env::var("KUMU_PANE")
        .ok()
        .and_then(|value| value.parse().ok())
}

/// A numeric argument is a pane id; anything else is read as a name.
pub(super) fn pane_target(target: Option<String>) -> PaneTarget {
    match target.as_deref().map(str::parse::<u64>) {
        Some(Ok(id)) => PaneTarget::Id(id),
        _ => PaneTarget::Name(target.unwrap_or_else(|| "focused".into())),
    }
}

pub(super) fn flags(args: &[String]) -> Result<(bool, Vec<String>), i32> {
    let mut json = false;
    let mut rest = Vec::new();
    for arg in args {
        match arg.as_str() {
            "--json" => json = true,
            "-h" | "--help" => {
                println!("{USAGE}");
                return Err(0);
            }
            other if other.starts_with('-') => {
                eprintln!("kumu: unknown option {other}\n{USAGE}");
                return Err(2);
            }
            other => rest.push(other.to_string()),
        }
    }
    Ok((json, rest))
}

/// Send one request to the instance that owns this pane and unwrap the reply
/// envelope. Everything the caller gets back is already checked for `ok` and
/// for belonging to this pane's Kumu.
///
/// There is no default address: a process that Kumu did not spawn has no
/// instance to talk to, and guessing one is how a command lands in the wrong
/// window.
pub(super) fn call(request: &Request) -> Result<Value, CliError> {
    let path = pane_socket_path().map_err(|message| CliError::new("unavailable", message))?;
    call_at_instance(&path, request, caller_instance())
}

/// The pid of the Kumu this pane belongs to, exported as [`PID_ENV`]. A reply
/// from another pid means another Kumu instance serves the socket.
fn caller_instance() -> Option<u32> {
    std::env::var(PID_ENV)
        .ok()
        .and_then(|value| value.parse().ok())
}

pub(super) fn call_at_instance(
    path: &Path,
    request: &Request,
    instance: Option<u32>,
) -> Result<Value, CliError> {
    let mut stream = UnixStream::connect(path).map_err(|error| {
        let message = match instance {
            Some(pid) => format!(
                "the Kumu that started this pane (pid {pid}) is no longer running: cannot reach {}: {error}\nreopen the pane, or the window",
                path.display()
            ),
            None => format!("cannot reach kumu at {}: {error}", path.display()),
        };
        CliError::new("unavailable", message)
    })?;
    let body = serde_json::to_string(&RequestLine {
        pid: instance,
        request: request.clone(),
    })
    .map_err(|error| CliError::new("internal", error.to_string()))?;
    let _ = stream.set_write_timeout(Some(REPLY_TIMEOUT));
    stream
        .write_all(format!("{body}\n").as_bytes())
        .and_then(|()| stream.flush())
        .map_err(|error| {
            CliError::new("unavailable", format!("cannot send the request: {error}"))
        })?;
    // The server gives up on a busy app after REPLY_TIMEOUT (or wait timeout
    // for `pane wait`); wait a little past that so its error reaches the user
    // instead of a silent hang.
    let read_timeout = match request {
        Request::Wait { timeout_secs, .. } => {
            Duration::from_secs((*timeout_secs).clamp(1, MAX_WAIT_TIMEOUT_SECS) + 10)
        }
        _ => REPLY_TIMEOUT + Duration::from_secs(2),
    };
    let _ = stream.set_read_timeout(Some(read_timeout));
    let mut line = String::new();
    let n = BufReader::new(stream.take(MAX_RESPONSE_BYTES))
        .read_line(&mut line)
        .map_err(|error| CliError::new("timeout", format!("kumu did not answer: {error}")))?;
    if n == 0 {
        return Err(CliError::new(
            "unavailable",
            "kumu closed the connection before replying",
        ));
    }
    let reply: Value = serde_json::from_str(line.trim())
        .map_err(|error| CliError::new("internal", format!("bad reply: {error}")))?;
    if let Some(expected) = instance
        && reply["pid"].as_u64() != Some(u64::from(expected))
    {
        // The address names one instance, so this is a bug rather than a user
        // mixing two windows. Refuse anyway: its pane ids mean nothing here.
        let served_by = reply["pid"]
            .as_u64()
            .map_or_else(|| "another process".to_string(), |pid| format!("pid {pid}"));
        return Err(CliError::new(
            "internal",
            format!(
                "the socket at {} is served by {served_by}, but {PID_ENV} says pid {expected}.\n\
                 If you pointed {socket} at this instance on purpose, unset {PID_ENV}; otherwise this is a bug — please report it",
                path.display(),
                socket = super::SOCKET_ENV,
            ),
        ));
    }
    if reply["ok"].as_bool() != Some(true) {
        let kind = reply["error"].as_str().unwrap_or("error");
        let message = reply["message"].as_str().unwrap_or("no detail");
        return Err(CliError::new(kind, message));
    }
    Ok(reply["result"].clone())
}

/// The last `count` lines of `text`; `count == 0` keeps nothing.
pub(super) fn last_lines(text: &str, count: usize) -> String {
    if count == 0 {
        return String::new();
    }
    let lines: Vec<&str> = text.lines().collect();
    lines[lines.len().saturating_sub(count)..].join("\n")
}

#[cfg(test)]
mod tests {
    use super::dispatch_cli;
    use crate::control::protocol::DEFAULT_WAIT_TIMEOUT_SECS;

    #[test]
    fn retired_mcp_subcommand_exits_with_usage_code_instead_of_launching_gui() {
        assert_eq!(dispatch_cli("mcp", &["serve".into()]), Some(2));
    }

    #[test]
    fn default_wait_timeout_stays_below_agent_bash_timeout() {
        const { assert!(DEFAULT_WAIT_TIMEOUT_SECS < 120) };
    }
}

//! Where each local coding agent's executable lives, and whether it can run.
//!
//! kumu does not speak any agent protocol itself: it starts the agent's TUI in
//! a project pane (see [`super::launch`]). This module only resolves the
//! executable — a GUI-launched process does not inherit the shell's PATH — and
//! checks that it is actually runnable, so the settings list can tell supported
//! from installed.
//!
//! Each agent has a `*_BIN` environment override; otherwise the usual install
//! locations are tried before falling back to a bare name on PATH.

use std::path::{Path, PathBuf};

/// Whether the agent `id`'s executable is present and runnable on this machine.
///
/// The registry says what kumu supports, not what is installed. This asks the
/// executable resolver, so a listed agent and a launchable one stay the same.
pub fn installed(id: &str) -> bool {
    executable(id).is_some_and(|command| is_executable(&command))
}

/// The resolved executable for a registry agent id, or `None` when the id is
/// not one kumu knows.
pub fn executable(agent: &str) -> Option<String> {
    Some(match agent {
        "opencode" => resolve_bin(
            "OPENCODE_BIN",
            "opencode",
            &[".opencode/bin/opencode", ".local/bin/opencode"],
        ),
        "omp" => resolve_bin("OMP_BIN", "omp", &[".local/bin/omp"]),
        "codex" => resolve_bin(
            "CODEX_BIN",
            "codex",
            &[".local/bin/codex", ".codex/bin/codex"],
        ),
        "claude" => resolve_bin("CLAUDE_BIN", "claude", &[".local/bin/claude"]),
        "pi" => resolve_bin("PI_BIN", "pi", &[".local/bin/pi", ".npm-global/bin/pi"]),
        "cursor" => cursor_bin(),
        "grok" => resolve_bin("GROK_BIN", "grok", &[".grok/bin/grok", ".local/bin/grok"]),
        "agy" => resolve_bin("AGY_BIN", "agy", &[".local/bin/agy"]),
        _ => return None,
    })
}

fn non_empty_env(key: &str) -> Option<String> {
    std::env::var(key).ok().filter(|v| !v.is_empty())
}

fn non_empty_home() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

/// Whether `command` names something launchable: a file at a path, or a bare
/// name that resolves on this process's PATH or the captured login-shell PATH.
fn is_executable(command: &str) -> bool {
    if command.is_empty() {
        return false;
    }
    if command.contains(std::path::MAIN_SEPARATOR) {
        return is_executable_file(Path::new(command));
    }
    let on_path = |path: &std::ffi::OsStr| {
        std::env::split_paths(path).any(|dir| is_executable_file(&dir.join(command)))
    };
    if std::env::var_os("PATH").is_some_and(|p| on_path(&p)) {
        return true;
    }
    // Finder-launched apps have launchd's minimal PATH; consult the captured
    // login-shell PATH so version-manager installs (nvm/fnm/mise/bun/cargo)
    // are recognized.
    crate::term::shell_env::cached_path().is_some_and(|p| on_path(&p))
}

/// Like [`installed`], but awaits login-shell PATH capture when needed. Call
/// from background threads (e.g. Settings open probe), never the UI thread.
pub fn installed_with_shell_env(id: &str) -> bool {
    let Some(command) = executable(id) else {
        return false;
    };
    if is_executable(&command) {
        return true;
    }
    if command.contains(std::path::MAIN_SEPARATOR) {
        return false;
    }
    crate::term::shell_env::captured_path().is_some_and(|path| {
        std::env::split_paths(&path).any(|dir| is_executable_file(&dir.join(&command)))
    })
}

/// A file the OS will actually run. A directory or a non-executable file that
/// happens to carry the agent's name must not count, or the row would claim
/// the agent is installed while launching it always fails.
fn is_executable_file(path: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    use std::os::unix::fs::PermissionsExt;
    meta.is_file() && meta.permissions().mode() & 0o111 != 0
}

fn first_executable(candidates: &[PathBuf]) -> Option<String> {
    candidates
        .iter()
        .find(|candidate| is_executable_file(candidate))
        .map(|candidate| candidate.to_string_lossy().into_owned())
}

fn resolve_bin(env_key: &str, name: &str, home_relatives: &[&str]) -> String {
    non_empty_env(env_key).unwrap_or_else(|| {
        let mut candidates = Vec::new();
        if let Some(home) = non_empty_home() {
            candidates.extend(home_relatives.iter().map(|rel| home.join(rel)));
        }
        candidates.push(PathBuf::from(format!("/opt/homebrew/bin/{name}")));
        candidates.push(PathBuf::from(format!("/usr/local/bin/{name}")));
        first_executable(&candidates).unwrap_or_else(|| name.to_string())
    })
}

/// Resolve the Cursor CLI executable: env override, then its install
/// locations, then PATH.
///
/// `~/.local/bin/agent` is shared with Grok Build on some setups, so it is
/// accepted only when its canonical target path identifies Cursor.
fn cursor_bin() -> String {
    non_empty_env("CURSOR_AGENT_BIN").unwrap_or_else(|| {
        let mut candidates = Vec::new();
        if let Some(home) = non_empty_home() {
            candidates.push(home.join(".local/bin/cursor-agent"));
            let agent = home.join(".local/bin/agent");
            if is_executable_file(&agent)
                && std::fs::canonicalize(&agent).is_ok_and(|target| {
                    target
                        .to_string_lossy()
                        .to_ascii_lowercase()
                        .contains("cursor")
                })
            {
                candidates.push(agent);
            }
        }
        candidates.push(PathBuf::from("/opt/homebrew/bin/cursor-agent"));
        candidates.push(PathBuf::from("/usr/local/bin/cursor-agent"));
        first_executable(&candidates).unwrap_or_else(|| "cursor-agent".to_string())
    })
}

#[cfg(test)]
mod tests {
    use super::{installed, is_executable};
    use crate::agent::AGENTS;

    #[test]
    fn every_agent_has_an_executable() {
        for agent in AGENTS.iter().map(|a| a.id) {
            assert!(super::executable(agent).is_some(), "{agent}");
        }
        assert!(super::executable("nope").is_none());
    }

    /// Detection must not take a path's word for it: a stale override or a
    /// binary the user uninstalled must not be listed as installed.
    #[test]
    fn a_missing_or_unrunnable_command_is_not_installed() {
        assert!(!is_executable("/nonexistent/kumu-agent"));
        assert!(!installed("nope"));
        #[cfg(unix)]
        {
            assert!(is_executable("/bin/sh"));
            assert!(!is_executable("/tmp"), "a directory is not a command");
        }
    }
}

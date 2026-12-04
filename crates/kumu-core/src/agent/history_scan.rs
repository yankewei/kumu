//! Read-only discovery of CLI conversations that already exist on disk.
//!
//! Kumu only learns about a conversation when an agent reports it from a pane.
//! A conversation started outside Kumu — or while `auto_resume` was off — never
//! reaches the sessions drawer, so the drawer offers to scan the two CLIs whose
//! on-disk formats are verified here:
//!
//! - Claude Code: `<CLAUDE_CONFIG_DIR|~/.claude>/projects/<encoded-cwd>/*.jsonl`
//! - Codex: `<CODEX_HOME|~/.codex>/sessions/**/rollout-*.jsonl`
//!
//! The scan is deliberately cheap and bounded: it reads the head of each file,
//! never writes, and never follows a path outside the project. The caller
//! imports the result with `Store::import_agent_session`, which leaves existing
//! rows (and a user's dismissal) alone.

use std::fs::{self, File};
use std::io::{Read, Take};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use chrono::{DateTime, Utc};
use serde_json::Value;

/// How much of each file the scan reads.
const HEAD_BYTES: u64 = 64 * 1024;
/// How many lines of that head it parses.
const HEAD_LINES: usize = 200;
/// How many candidate files it opens per agent, newest first.
const MAX_FILES_PER_AGENT: usize = 300;
/// How many sessions it returns per agent.
const MAX_SESSIONS_PER_AGENT: usize = 40;
/// Longest title it keeps.
const MAX_TITLE_CHARS: usize = 100;
/// Codex sessions older than this are not even opened.
const CODEX_HORIZON: Duration = Duration::from_secs(60 * 60 * 24 * 120);

/// One conversation found on disk, ready to import.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiscoveredSession {
    /// Registry id (`"claude"`, `"codex"`).
    pub agent: &'static str,
    pub session_id: String,
    pub cwd: String,
    pub title: String,
    /// `YYYY-MM-DD HH:MM:SS` in UTC, as `agent_sessions.last_active_at` stores it.
    pub last_active_at: String,
}

/// Conversations on disk whose working directory is `project_root` (or inside
/// it), newest first, capped per agent.
pub fn scan(project_root: &Path) -> Vec<DiscoveredSession> {
    let Some(home) = home_dir() else {
        return Vec::new();
    };
    let claude = config_dir("CLAUDE_CONFIG_DIR", &home, ".claude");
    let codex = config_dir("CODEX_HOME", &home, ".codex");
    scan_with(&claude, &codex, project_root)
}

/// [`scan`] over explicit config directories, so a test can point it at a
/// temporary tree without touching the environment.
#[cfg(test)]
fn scan_in(home: Option<&Path>, project_root: &Path) -> Vec<DiscoveredSession> {
    let Some(home) = home else {
        return Vec::new();
    };
    scan_with(&home.join(".claude"), &home.join(".codex"), project_root)
}

fn scan_with(
    claude_config: &Path,
    codex_config: &Path,
    project_root: &Path,
) -> Vec<DiscoveredSession> {
    let mut found = scan_claude(claude_config, project_root);
    found.extend(scan_codex(codex_config, project_root));
    found
}

fn scan_claude(config: &Path, project_root: &Path) -> Vec<DiscoveredSession> {
    let root = config.join("projects");
    let Ok(entries) = fs::read_dir(&root) else {
        return Vec::new();
    };
    // Claude Code has encoded the same cwd two ways across versions: early
    // builds replaced `/` only, later ones replace every character outside
    // `[A-Za-z0-9-]`. Look for both; the file's own `cwd` decides.
    let encoded = claude_path_candidates(project_root);
    let mut files = Vec::new();
    for entry in entries.filter_map(Result::ok) {
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        // Exact cwd, or a session started in a subdirectory of it.
        let matches = encoded
            .iter()
            .any(|candidate| name == candidate || name.starts_with(&format!("{candidate}-")));
        if !matches {
            continue;
        }
        let Ok(children) = fs::read_dir(entry.path()) else {
            continue;
        };
        for child in children.filter_map(Result::ok) {
            let path = child.path();
            if path.extension().is_some_and(|ext| ext == "jsonl") {
                files.push(path);
            }
        }
    }
    collect(project_root, files, "claude", parse_claude)
}

fn scan_codex(config: &Path, project_root: &Path) -> Vec<DiscoveredSession> {
    let mut files = Vec::new();
    walk_rollouts(&config.join("sessions"), SystemTime::now(), &mut files);
    collect(project_root, files, "codex", parse_codex)
}

/// Open the newest candidates and keep the ones that belong to `project_root`.
fn collect(
    project_root: &Path,
    mut files: Vec<PathBuf>,
    agent: &'static str,
    parse: fn(&Path, &Path, &'static str) -> Option<DiscoveredSession>,
) -> Vec<DiscoveredSession> {
    files.sort_by_key(|path| std::cmp::Reverse(mtime(path)));
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for path in files.into_iter().take(MAX_FILES_PER_AGENT) {
        if out.len() >= MAX_SESSIONS_PER_AGENT {
            break;
        }
        let Some(session) = parse(&path, project_root, agent) else {
            continue;
        };
        if !seen.insert(session.session_id.clone()) {
            continue;
        }
        out.push(session);
    }
    out
}

fn walk_rollouts(dir: &Path, now: SystemTime, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.filter_map(Result::ok) {
        let path = entry.path();
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if file_type.is_dir() {
            walk_rollouts(&path, now, out);
            continue;
        }
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        if !name.starts_with("rollout-") || !name.ends_with(".jsonl") {
            continue;
        }
        if let Some(modified) = mtime(&path)
            && now
                .duration_since(modified)
                .is_ok_and(|age| age > CODEX_HORIZON)
        {
            continue;
        }
        out.push(path);
    }
}

fn parse_claude(
    path: &Path,
    project_root: &Path,
    agent: &'static str,
) -> Option<DiscoveredSession> {
    let head = read_head(path)?;
    let mut session_id = None;
    let mut cwd = None;
    let mut title = String::new();
    for line in head.lines().take(HEAD_LINES) {
        let Ok(value) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        if cwd.is_none() {
            cwd = value
                .get("cwd")
                .and_then(Value::as_str)
                .map(str::to_string)
                .filter(|cwd| !cwd.is_empty());
        }
        if session_id.is_none() {
            session_id = value
                .get("sessionId")
                .and_then(Value::as_str)
                .map(str::to_string)
                .filter(|id| !id.is_empty());
        }
        if title.is_empty()
            && value.get("type").and_then(Value::as_str) == Some("user")
            && value.get("isSidechain").and_then(Value::as_bool) != Some(true)
        {
            title = value
                .get("message")
                .map(message_text)
                .map(|text| clean_title(&text))
                .unwrap_or_default();
        }
        if title.is_empty() && value.get("type").and_then(Value::as_str) == Some("summary") {
            title = value
                .get("summary")
                .and_then(Value::as_str)
                .map(clean_title)
                .unwrap_or_default();
        }
        if session_id.is_some() && cwd.is_some() && !title.is_empty() {
            break;
        }
    }
    let cwd = cwd?;
    if !within(project_root, &cwd) {
        return None;
    }
    let session_id = session_id.or_else(|| path.file_stem()?.to_str().map(str::to_string))?;
    Some(DiscoveredSession {
        agent,
        session_id,
        title: if title.is_empty() {
            "Claude Code 会话".to_string()
        } else {
            title
        },
        cwd,
        last_active_at: sqlite_time(mtime(path).unwrap_or_else(SystemTime::now)),
    })
}

fn parse_codex(path: &Path, project_root: &Path, agent: &'static str) -> Option<DiscoveredSession> {
    let head = read_head(path)?;
    let mut session_id = None;
    let mut cwd = None;
    let mut reported_at = None;
    let mut title = String::new();
    for line in head.lines().take(HEAD_LINES) {
        let Ok(value) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let payload = value.get("payload");
        match value.get("type").and_then(Value::as_str) {
            Some("session_meta") => {
                let Some(payload) = payload else {
                    continue;
                };
                session_id = payload
                    .get("session_id")
                    .or_else(|| payload.get("id"))
                    .and_then(Value::as_str)
                    .map(str::to_string)
                    .filter(|id| !id.is_empty())
                    .or(session_id);
                cwd = payload
                    .get("cwd")
                    .and_then(Value::as_str)
                    .map(str::to_string)
                    .filter(|cwd| !cwd.is_empty())
                    .or(cwd);
                reported_at = payload
                    .get("timestamp")
                    .and_then(Value::as_str)
                    .and_then(parse_rfc3339)
                    .or(reported_at);
            }
            Some("response_item") => {
                let Some(payload) = payload else {
                    continue;
                };
                if title.is_empty()
                    && payload.get("type").and_then(Value::as_str) == Some("message")
                    && payload.get("role").and_then(Value::as_str) == Some("user")
                {
                    title = payload
                        .get("content")
                        .map(message_text)
                        .map(|text| clean_title(&text))
                        .unwrap_or_default();
                }
            }
            _ => {}
        }
        if session_id.is_some() && cwd.is_some() && !title.is_empty() {
            break;
        }
    }
    let cwd = cwd?;
    if !within(project_root, &cwd) {
        return None;
    }
    let session_id = session_id.or_else(|| rollout_session_id(path))?;
    Some(DiscoveredSession {
        agent,
        session_id,
        title: if title.is_empty() {
            "Codex 会话".to_string()
        } else {
            title
        },
        cwd,
        // The file's mtime is the last time the conversation was written, so
        // it orders better than the creation time in `session_meta`.
        last_active_at: sqlite_time(mtime(path).or(reported_at).unwrap_or_else(SystemTime::now)),
    })
}

/// The user text of a message payload: a string or the text parts of an array.
fn message_text(message: &Value) -> String {
    let content = message.get("content").unwrap_or(message);
    if let Some(text) = content.as_str() {
        return text.to_string();
    }
    let Some(parts) = content.as_array() else {
        return String::new();
    };
    parts
        .iter()
        .filter_map(|part| part.get("text").and_then(Value::as_str))
        .collect::<Vec<_>>()
        .join(" ")
}

/// A short, single-line title that skips harness-injected context.
fn clean_title(text: &str) -> String {
    let text = text.trim();
    if text.is_empty()
        || text.starts_with('<')
        || text.starts_with("Caveat:")
        || text.starts_with("You are Claude")
    {
        return String::new();
    }
    let collapsed = text.split_whitespace().collect::<Vec<_>>().join(" ");
    collapsed.chars().take(MAX_TITLE_CHARS).collect()
}

/// Whether `cwd` is `root` or inside it, comparing whole path components.
fn within(root: &Path, cwd: &str) -> bool {
    let cwd = Path::new(cwd.trim());
    if cwd == root {
        return true;
    }
    cwd.strip_prefix(root).is_ok()
}

fn read_head(path: &Path) -> Option<String> {
    let file = File::open(path).ok()?;
    let mut head: Take<File> = file.take(HEAD_BYTES);
    let mut bytes = Vec::new();
    head.read_to_end(&mut bytes).ok()?;
    let end = bytes
        .iter()
        .rposition(|byte| *byte == b'\n')
        .unwrap_or(bytes.len());
    Some(String::from_utf8_lossy(&bytes[..end]).into_owned())
}

fn home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME").map(PathBuf::from)
}

/// A CLI's config directory: its environment override when set (the same
/// variables `crate::agent::integration` honours), else the default under
/// `home`.
fn config_dir(variable: &str, home: &Path, default: &str) -> PathBuf {
    std::env::var_os(variable)
        .map(PathBuf::from)
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or_else(|| home.join(default))
}

/// The directory names Claude Code may have given `path`, newest scheme
/// first: every character outside `[A-Za-z0-9-]` becomes `-`, and the older
/// `/`-only encoding stays for sessions written by earlier versions.
fn claude_path_candidates(path: &Path) -> Vec<String> {
    let text = path.to_string_lossy();
    let trimmed = text.trim_end_matches('/');
    if trimmed.is_empty() {
        return vec!["-".to_string()];
    }
    let sanitized: String = trimmed
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || ch == '-' {
                ch
            } else {
                '-'
            }
        })
        .collect();
    let slash_only = trimmed.replace('/', "-");
    if sanitized == slash_only {
        vec![sanitized]
    } else {
        vec![sanitized, slash_only]
    }
}

/// `rollout-2026-11-11T21-59-18-<uuid>_<uuid>.jsonl` → its session id.
fn rollout_session_id(path: &Path) -> Option<String> {
    let stem = path.file_stem()?.to_str()?.strip_prefix("rollout-")?;
    // The name starts with an ISO timestamp; the first UUID after it is the
    // session's own id.
    let rest = stem.get(20..)?;
    let candidate = rest.split('_').next()?;
    (!candidate.is_empty()).then(|| candidate.to_string())
}

fn mtime(path: &Path) -> Option<SystemTime> {
    fs::metadata(path).ok()?.modified().ok()
}

fn parse_rfc3339(text: &str) -> Option<SystemTime> {
    let parsed = DateTime::parse_from_rfc3339(text).ok()?;
    Some(parsed.with_timezone(&Utc).into())
}

fn sqlite_time(time: SystemTime) -> String {
    let time: DateTime<Utc> = time.into();
    time.format("%Y-%m-%d %H:%M:%S").to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_project(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "kumu-history-{name}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        fs::create_dir_all(&dir).expect("temp project");
        dir
    }

    /// Writes one Claude Code session file for `agent_cwd` under `dir`.
    fn write_claude_session(dir: &Path, id: &str, agent_cwd: &Path, text: &str) {
        fs::create_dir_all(dir).expect("claude dir");
        fs::write(
            dir.join(format!("{id}.jsonl")),
            format!(
                "{{\"type\":\"queue-operation\",\"sessionId\":\"{id}\"}}\n\
                 {{\"type\":\"user\",\"isSidechain\":false,\"sessionId\":\"{id}\",\"cwd\":\"{}\",\"message\":{{\"role\":\"user\",\"content\":[{{\"type\":\"text\",\"text\":\"{text}\"}}]}}}}\n",
                agent_cwd.display()
            ),
        )
        .expect("claude file");
    }

    #[test]
    fn discovery_handles_both_claude_directory_encodings_and_isolates_projects() {
        let home = temp_project("scan-home");
        // `_` and `.` make the two encodings differ, which is where a
        // slash-only match used to miss every session.
        let project = home.join("work").join("my_project.v2");
        fs::create_dir_all(&project).expect("project");
        let other = temp_project("scan-other");
        let claude = home.join(".claude/projects");

        let slash_only = project.to_string_lossy().replace('/', "-");
        let sanitized: String = project
            .to_string_lossy()
            .chars()
            .map(|ch| {
                if ch.is_ascii_alphanumeric() || ch == '-' {
                    ch
                } else {
                    '-'
                }
            })
            .collect();
        assert_ne!(slash_only, sanitized, "the two encodings must differ here");

        // An older Claude Code wrote the slash-only directory; a newer one the
        // sanitized one. Both must be found.
        write_claude_session(&claude.join(&slash_only), "old", &project, "旧编码的会话");
        write_claude_session(&claude.join(&sanitized), "new", &project, "新编码的会话");
        // A sibling project whose directory has the same prefix must not leak
        // in; the file's cwd is checked.
        write_claude_session(
            &claude.join(format!("{sanitized}-elsewhere")),
            "sibling",
            &other,
            "别的项目",
        );
        // A subdirectory session is the same project.
        let sub = project.join("src");
        write_claude_session(
            &claude.join(format!("{sanitized}-src")),
            "sub",
            &sub,
            "子目录会话",
        );

        let found = scan_in(Some(&home), &project);
        let mut ids: Vec<&str> = found.iter().map(|row| row.session_id.as_str()).collect();
        ids.sort_unstable();
        assert_eq!(ids, vec!["new", "old", "sub"]);
        assert!(scan_in(Some(&home), &other).is_empty());
    }

    #[test]
    fn codex_session_reads_meta_then_first_user_message() {
        let project = temp_project("codex-project");
        let dir = temp_project("codex-sessions");
        let file =
            dir.join("rollout-2026-11-11T21-59-18-01a1cae4-793f-7373-b4df-02c87a4e9023.jsonl");
        fs::write(
            &file,
            format!(
                "{{\"type\":\"session_meta\",\"payload\":{{\"session_id\":\"01a1cae4-793f-7373-b4df-02c87a4e9023\",\"cwd\":\"{}\",\"timestamp\":\"2024-01-01T00:00:00Z\"}}}}\n\
                 {{\"type\":\"response_item\",\"payload\":{{\"type\":\"message\",\"role\":\"developer\",\"content\":[{{\"type\":\"input_text\",\"text\":\"<skills_instructions>\"}}]}}}}\n\
                 {{\"type\":\"response_item\",\"payload\":{{\"type\":\"message\",\"role\":\"user\",\"content\":[{{\"type\":\"input_text\",\"text\":\"  修复   右侧面板  \"}}]}}}}\n",
                project.display()
            ),
        )
        .expect("codex file");

        let parsed = parse_codex(&file, &project, "codex").expect("session parsed");
        assert_eq!(parsed.session_id, "01a1cae4-793f-7373-b4df-02c87a4e9023");
        assert_eq!(parsed.title, "修复 右侧面板");
        // Ordering follows the file's last write, not the creation time the
        // first line carries (2024-01-01 here).
        assert_eq!(parsed.last_active_at, sqlite_time(mtime(&file).unwrap()));
        assert!(parse_codex(&file, &temp_project("codex-other"), "codex").is_none());
    }

    /// Newer rollouts may name the session only as `id`.
    #[test]
    fn codex_meta_id_alone_names_the_session() {
        let project = temp_project("codex-id-project");
        let dir = temp_project("codex-id-sessions");
        let file = dir.join("rollout-2026-11-11T21-59-18-ignored.jsonl");
        fs::write(
            &file,
            format!(
                "{{\"type\":\"session_meta\",\"payload\":{{\"id\":\"only-id\",\"cwd\":\"{}\"}}}}\n",
                project.display()
            ),
        )
        .expect("codex file");
        let parsed = parse_codex(&file, &project, "codex").expect("session parsed");
        assert_eq!(parsed.session_id, "only-id");
        assert_eq!(parsed.title, "Codex 会话");
    }

    #[test]
    fn both_claude_directory_encodings_are_candidates() {
        // A plain path has one encoding.
        assert_eq!(
            claude_path_candidates(Path::new("/a/b-c")),
            vec!["-a-b-c".to_string()]
        );
        // A path with `_` or `.` differs: the sanitized scheme comes first,
        // the older slash-only one second.
        let candidates = claude_path_candidates(Path::new("/a/my_project.v2"));
        assert_eq!(
            candidates,
            vec![
                "-a-my-project-v2".to_string(),
                "-a-my_project.v2".to_string()
            ]
        );
    }

    #[test]
    fn injected_context_never_becomes_a_title() {
        assert_eq!(clean_title("<command-name>/clear</command-name>"), "");
        assert_eq!(clean_title("Caveat: The messages below..."), "");
        assert_eq!(clean_title("   "), "");
        assert_eq!(clean_title("正常标题"), "正常标题");
    }
}

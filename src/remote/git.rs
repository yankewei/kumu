use futures::channel::mpsc::UnboundedSender;
use kumu_core::git::{self, Change, Commit, is_safe_repo_rel_path, truncate_utf8};
use serde::Serialize;
use serde_json::{Value, json};

use crate::control::{Command, ControlError};

use super::resolve_project_path;

/// Raw patch ceiling for `git.diff` / `git.commitDiff`, leaving headroom for
/// JSON escaping and the RPC envelope inside `MAX_MESSAGE_BYTES` (2 MB).
pub(super) const MAX_PATCH_RPC_BYTES: usize = 1_200_000;
const DEFAULT_CHANGES_LIMIT: usize = 1000;
const MAX_CHANGES_LIMIT: usize = 2000;
const DEFAULT_LOG_LIMIT: usize = 50;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct GitChangeDto {
    path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    original: Option<String>,
    status: String,
    staged: bool,
}

impl From<Change> for GitChangeDto {
    fn from(change: Change) -> Self {
        Self {
            path: change.path,
            original: change.original,
            status: change.status.to_string(),
            staged: change.staged,
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct GitCommitDto {
    hash: String,
    short: String,
    refs: Vec<String>,
    author: String,
    date: String,
    subject: String,
    parents: usize,
}

impl From<Commit> for GitCommitDto {
    fn from(commit: Commit) -> Self {
        Self {
            hash: commit.hash,
            short: commit.short,
            refs: commit.refs,
            author: commit.author,
            date: commit.date,
            subject: commit.subject,
            parents: commit.parents,
        }
    }
}

pub(super) fn handle_changes(
    commands: &UnboundedSender<Command>,
    params: Value,
) -> Result<Value, ControlError> {
    let project_id = params
        .get("project")
        .and_then(Value::as_i64)
        .ok_or_else(|| ControlError::new("badRequest", "missing 'project' parameter"))?;
    let limit = params
        .get("limit")
        .and_then(Value::as_u64)
        .map(|v| (v as usize).clamp(1, MAX_CHANGES_LIMIT))
        .unwrap_or(DEFAULT_CHANGES_LIMIT);

    let project_path = resolve_project_path(commands, project_id)?;
    let Some(branch) = git::repo_branch(&project_path) else {
        return Ok(json!({
            "isRepo": false,
            "branch": "",
            "staged": [],
            "unstaged": [],
            "totalStaged": 0,
            "totalUnstaged": 0,
            "truncated": false,
        }));
    };

    let changes = git::changes(&project_path)
        .map_err(|error| ControlError::new("internal", error))?;
    let total_staged = changes.staged.len();
    let total_unstaged = changes.unstaged.len();
    let truncated = total_staged > limit || total_unstaged > limit;

    let staged: Vec<GitChangeDto> = changes
        .staged
        .into_iter()
        .take(limit)
        .map(GitChangeDto::from)
        .collect();
    let unstaged: Vec<GitChangeDto> = changes
        .unstaged
        .into_iter()
        .take(limit)
        .map(GitChangeDto::from)
        .collect();

    Ok(json!({
        "isRepo": true,
        "branch": branch,
        "staged": staged,
        "unstaged": unstaged,
        "totalStaged": total_staged,
        "totalUnstaged": total_unstaged,
        "truncated": truncated,
    }))
}

pub(super) fn handle_diff(
    commands: &UnboundedSender<Command>,
    params: Value,
) -> Result<Value, ControlError> {
    let project_id = params
        .get("project")
        .and_then(Value::as_i64)
        .ok_or_else(|| ControlError::new("badRequest", "missing 'project' parameter"))?;
    let path = params
        .get("path")
        .and_then(Value::as_str)
        .ok_or_else(|| ControlError::new("badRequest", "missing 'path' parameter"))?;
    let staged = params
        .get("staged")
        .and_then(Value::as_bool)
        .unwrap_or(false);

    if !is_safe_repo_rel_path(path) {
        return Err(ControlError::new("badRequest", "invalid relative file path"));
    }

    let project_path = resolve_project_path(commands, project_id)?;
    let changes = git::changes(&project_path)
        .map_err(|error| ControlError::new("internal", error))?;
    let list = if staged {
        &changes.staged
    } else {
        &changes.unstaged
    };
    let change = list
        .iter()
        .find(|entry| entry.path == path)
        .ok_or_else(|| {
            ControlError::new(
                "notFound",
                format!("no matching change found for '{path}'"),
            )
        })?;

    let patch = git::change_diff(&project_path, change)
        .map_err(|error| ControlError::new("internal", error))?;
    let (body, rpc_truncated) = truncate_utf8(&patch.patch, MAX_PATCH_RPC_BYTES);

    Ok(json!({
        "path": path,
        "patch": body,
        "truncated": patch.truncated || rpc_truncated,
    }))
}

pub(super) fn handle_log(
    commands: &UnboundedSender<Command>,
    params: Value,
) -> Result<Value, ControlError> {
    let project_id = params
        .get("project")
        .and_then(Value::as_i64)
        .ok_or_else(|| ControlError::new("badRequest", "missing 'project' parameter"))?;
    let limit = params
        .get("limit")
        .and_then(Value::as_u64)
        .map(|v| v as usize)
        .unwrap_or(DEFAULT_LOG_LIMIT);
    let offset = params
        .get("offset")
        .and_then(Value::as_u64)
        .map(|v| v as usize)
        .unwrap_or(0);

    let project_path = resolve_project_path(commands, project_id)?;
    if git::repo_branch(&project_path).is_none() {
        return Ok(json!({
            "isRepo": false,
            "branch": "",
            "commits": [],
            "hasMore": false,
        }));
    }

    let page = git::history_page(&project_path, limit, offset)
        .map_err(|error| ControlError::new("internal", error))?;
    let commits: Vec<GitCommitDto> = page.commits.into_iter().map(GitCommitDto::from).collect();

    Ok(json!({
        "isRepo": true,
        "branch": page.branch,
        "commits": commits,
        "hasMore": page.has_more,
    }))
}

pub(super) fn handle_commit_diff(
    commands: &UnboundedSender<Command>,
    params: Value,
) -> Result<Value, ControlError> {
    let project_id = params
        .get("project")
        .and_then(Value::as_i64)
        .ok_or_else(|| ControlError::new("badRequest", "missing 'project' parameter"))?;
    let hash = params
        .get("hash")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| ControlError::new("badRequest", "missing 'hash' parameter"))?;

    let project_path = resolve_project_path(commands, project_id)?;
    let patch = git::commit_diff(&project_path, hash)
        .map_err(|error| ControlError::new("internal", error))?;
    let (body, rpc_truncated) = truncate_utf8(&patch.patch, MAX_PATCH_RPC_BYTES);

    Ok(json!({
        "hash": hash,
        "patch": body,
        "truncated": patch.truncated || rpc_truncated,
    }))
}

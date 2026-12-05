use std::collections::{HashSet, VecDeque};
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use futures::channel::mpsc::UnboundedSender;
use kumu_core::artifacts::{self, ArtifactKind, ArtifactServer};
use kumu_core::git::truncate_utf8;
use serde_json::{Value, json};

use crate::control::{Command, ControlError};

use super::{generate_token, resolve_project_path};

/// Raw text ceiling for `artifact.get`, leaving generous headroom for JSON
/// escaping and the RPC envelope inside `MAX_MESSAGE_BYTES` (2 MB).
pub(super) const MAX_CONTENT_BYTES: usize = 1_200_000;
const DEFAULT_LIST_LIMIT: usize = 50;
const MAX_LIST_LIMIT: usize = 200;
const MAX_OPEN_SERVERS_PER_CLIENT: usize = 8;
pub(super) const ARTIFACT_COOKIE_NAME: &str = "kumu_artifact_token";

/// Per-client registry of live per-artifact HTTP servers. Dropping the map
/// stops every server when the WebSocket disconnects.
#[derive(Default)]
pub(super) struct OpenArtifactServers {
    entries: VecDeque<(String, ArtifactServer)>,
}

impl OpenArtifactServers {
    pub(super) fn insert(&mut self, handle_id: String, server: ArtifactServer) {
        while self.entries.len() >= MAX_OPEN_SERVERS_PER_CLIENT {
            self.entries.pop_front();
        }
        self.entries.push_back((handle_id, server));
    }

    pub(super) fn remove(&mut self, handle_id: &str) -> bool {
        if let Some(pos) = self.entries.iter().position(|(id, _)| id == handle_id) {
            self.entries.remove(pos);
            true
        } else {
            false
        }
    }

    pub(super) fn clear(&mut self) {
        self.entries.clear();
    }
}

pub(super) fn handle_list(
    commands: &UnboundedSender<Command>,
    store_root: &Path,
    params: Value,
) -> Result<Value, ControlError> {
    let project_id = params
        .get("project")
        .and_then(Value::as_i64)
        .ok_or_else(|| ControlError::new("badRequest", "missing 'project' parameter"))?;
    let agent_filter = params
        .get("agent")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let session_filter = params
        .get("sessionId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let limit = params
        .get("limit")
        .and_then(Value::as_u64)
        .map(|v| (v as usize).clamp(1, MAX_LIST_LIMIT))
        .unwrap_or(DEFAULT_LIST_LIMIT);

    let project_path = resolve_project_path(commands, project_id)?;
    let canonical_project = canonical_string(&project_path);

    let all = artifacts::scan_all(store_root);
    let mut matching_project = Vec::new();
    for artifact in all {
        let meta_path = &artifact.meta.project_path;
        if meta_path == &canonical_project
            || meta_path == project_path.to_string_lossy().as_ref()
            || canonical_string(Path::new(meta_path)) == canonical_project
        {
            matching_project.push(artifact.meta);
        }
    }

    let mut session_items = Vec::new();
    let mut session_ids = HashSet::new();
    if let (Some(agent), Some(session_id)) = (agent_filter, session_filter) {
        for meta in &matching_project {
            if meta.agent == agent && meta.session_id == session_id {
                session_ids.insert(meta.id.clone());
                session_items.push(meta.clone());
            }
        }
    }

    let project_items: Vec<_> = matching_project
        .into_iter()
        .filter(|meta| !session_ids.contains(&meta.id))
        .collect();

    let session_total = session_items.len();
    let project_total = project_items.len();
    session_items.truncate(limit);
    let project_items: Vec<_> = project_items.into_iter().take(limit).collect();

    Ok(json!({
        "session": session_items,
        "project": project_items,
        "sessionTotal": session_total,
        "projectTotal": project_total,
    }))
}

pub(super) fn handle_get(store_root: &Path, params: Value) -> Result<Value, ControlError> {
    let id = params
        .get("id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| ControlError::new("badRequest", "missing 'id' parameter"))?;

    let artifact = artifacts::find(store_root, id)
        .ok_or_else(|| ControlError::new("notFound", format!("artifact '{id}' not found")))?;

    if artifact.meta.kind == ArtifactKind::Html {
        return Ok(json!({
            "meta": artifact.meta,
            "content": "",
            "truncated": false,
        }));
    }

    let file = File::open(artifact.entry_path()).map_err(|error| {
        ControlError::new("internal", format!("failed to open artifact: {error}"))
    })?;
    let mut bytes = Vec::new();
    file.take(MAX_CONTENT_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| {
            ControlError::new("internal", format!("failed to read artifact: {error}"))
        })?;
    let hit_cap = bytes.len() > MAX_CONTENT_BYTES;
    if hit_cap {
        bytes.truncate(MAX_CONTENT_BYTES);
    }
    let text = String::from_utf8_lossy(&bytes);
    let (content, utf8_truncated) = truncate_utf8(&text, MAX_CONTENT_BYTES);

    Ok(json!({
        "meta": artifact.meta,
        "content": content,
        "truncated": hit_cap || utf8_truncated,
    }))
}

pub(super) fn handle_open(
    store_root: &Path,
    bind_all: bool,
    servers: &Arc<Mutex<OpenArtifactServers>>,
    params: Value,
) -> Result<Value, ControlError> {
    let id = params
        .get("id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| ControlError::new("badRequest", "missing 'id' parameter"))?;

    let artifact = artifacts::find(store_root, id)
        .ok_or_else(|| ControlError::new("notFound", format!("artifact '{id}' not found")))?;

    let handle_id = generate_token();
    let cookie_token = generate_token();
    let server = ArtifactServer::start_remote(
        &artifact.dir,
        &artifact.entry_path(),
        bind_all,
        ARTIFACT_COOKIE_NAME,
        &cookie_token,
    )
    .map_err(|error| ControlError::new("internal", error.to_string()))?;

    let port = server.port();
    let entry_path = server.entry_path().to_string();

    if let Ok(mut guard) = servers.lock() {
        guard.insert(handle_id.clone(), server);
    }

    Ok(json!({
        "handleId": handle_id,
        "port": port,
        "entryPath": entry_path,
        "cookieName": ARTIFACT_COOKIE_NAME,
        "cookieToken": cookie_token,
    }))
}

pub(super) fn handle_close(
    servers: &Arc<Mutex<OpenArtifactServers>>,
    params: Value,
) -> Result<Value, ControlError> {
    let handle_id = params
        .get("handleId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| ControlError::new("badRequest", "missing 'handleId' parameter"))?;

    let closed = servers
        .lock()
        .map(|mut guard| guard.remove(handle_id))
        .unwrap_or(false);
    Ok(json!({ "closed": closed }))
}

fn canonical_string(path: &Path) -> String {
    fs::canonicalize(path)
        .unwrap_or_else(|_| PathBuf::from(path))
        .to_string_lossy()
        .into_owned()
}

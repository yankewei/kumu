use std::collections::{HashMap, HashSet, VecDeque};
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use futures::channel::mpsc::UnboundedSender;
use kumu_core::artifacts::{self, ArtifactKind};
use kumu_core::git::truncate_utf8;
use serde_json::{Value, json};

use crate::control::{Command, ControlError};

use super::{generate_token, resolve_project_path};

/// Raw text ceiling for `artifact.get`, leaving generous headroom for JSON
/// escaping and the RPC envelope inside `MAX_MESSAGE_BYTES` (2 MB).
pub(super) const MAX_CONTENT_BYTES: usize = 1_200_000;
const DEFAULT_LIST_LIMIT: usize = 50;
const MAX_LIST_LIMIT: usize = 200;
const MAX_OPEN_PER_OWNER: usize = 8;
const MAX_OPEN_TOTAL: usize = 64;
pub(super) const ARTIFACT_COOKIE_NAME: &str = "kumu_artifact_token";

#[derive(Clone)]
pub(super) struct ArtifactRegistration {
    pub owner_id: u64,
    pub root: PathBuf,
    pub cookie_token: String,
}

/// Shared registry of open artifact handles multiplexed onto the main remote
/// bridge port under `/artifacts/<handle_id>/...`.
///
/// Tracks live WebSocket `owner_id`s so an in-flight async `artifact.open`
/// finishing after its owning WebSocket disconnects cannot leave an orphan
/// handle behind.
#[derive(Default)]
pub(super) struct ArtifactRegistry {
    active_owners: HashSet<u64>,
    entries: HashMap<String, ArtifactRegistration>,
    owner_order: HashMap<u64, VecDeque<String>>,
    global_order: VecDeque<String>,
}

impl ArtifactRegistry {
    pub(super) fn register_owner(&mut self, owner_id: u64) {
        self.active_owners.insert(owner_id);
    }

    pub(super) fn close_owner(&mut self, owner_id: u64) {
        self.active_owners.remove(&owner_id);
        if let Some(handles) = self.owner_order.remove(&owner_id) {
            for id in handles {
                self.entries.remove(&id);
            }
        }
        self.global_order.retain(|id| self.entries.contains_key(id));
    }

    /// Returns `false` if `owner_id` has already disconnected.
    pub(super) fn insert(
        &mut self,
        owner_id: u64,
        handle_id: String,
        root: PathBuf,
        cookie_token: String,
    ) -> bool {
        if !self.active_owners.contains(&owner_id) {
            return false;
        }
        let per_owner = self.owner_order.entry(owner_id).or_default();
        while per_owner.len() >= MAX_OPEN_PER_OWNER {
            if let Some(evicted) = per_owner.pop_front() {
                self.entries.remove(&evicted);
                self.global_order.retain(|id| id != &evicted);
            }
        }
        while self.entries.len() >= MAX_OPEN_TOTAL {
            if let Some(evicted) = self.global_order.pop_front() {
                if let Some(removed) = self.entries.remove(&evicted)
                    && let Some(queue) = self.owner_order.get_mut(&removed.owner_id)
                {
                    queue.retain(|id| id != &evicted);
                }
            } else {
                break;
            }
        }
        self.entries.insert(
            handle_id.clone(),
            ArtifactRegistration {
                owner_id,
                root,
                cookie_token,
            },
        );
        self.owner_order
            .entry(owner_id)
            .or_default()
            .push_back(handle_id.clone());
        self.global_order.push_back(handle_id);
        true
    }

    pub(super) fn remove_for_owner(&mut self, owner_id: u64, handle_id: &str) -> bool {
        let owned = self
            .entries
            .get(handle_id)
            .is_some_and(|entry| entry.owner_id == owner_id);
        if !owned {
            return false;
        }
        self.entries.remove(handle_id);
        if let Some(queue) = self.owner_order.get_mut(&owner_id) {
            queue.retain(|id| id != handle_id);
        }
        self.global_order.retain(|id| id != handle_id);
        true
    }

    pub(super) fn get(&self, handle_id: &str) -> Option<ArtifactRegistration> {
        self.entries.get(handle_id).cloned()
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
    server_port: u16,
    is_proxied_https: bool,
    owner_id: u64,
    registry: &Arc<Mutex<ArtifactRegistry>>,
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

    let (canonical_root, entry_path) =
        artifacts::canonicalize_entry(&artifact.dir, &artifact.entry_path())
            .map_err(|error| ControlError::new("internal", error.to_string()))?;

    let handle_id = generate_token();
    let cookie_token = generate_token();
    let path_prefix = format!("/artifacts/{handle_id}");
    let cookie_path = format!("{path_prefix}/");

    let inserted = registry
        .lock()
        .map(|mut guard| {
            guard.insert(
                owner_id,
                handle_id.clone(),
                canonical_root,
                cookie_token.clone(),
            )
        })
        .unwrap_or(false);
    if !inserted {
        return Err(ControlError::new("unavailable", "client session closed"));
    }

    Ok(json!({
        "handleId": handle_id,
        "port": server_port,
        "entryPath": entry_path,
        "pathPrefix": path_prefix,
        "cookieName": ARTIFACT_COOKIE_NAME,
        "cookieToken": cookie_token,
        "cookiePath": cookie_path,
        "secure": is_proxied_https,
    }))
}

pub(super) fn handle_close(
    owner_id: u64,
    registry: &Arc<Mutex<ArtifactRegistry>>,
    params: Value,
) -> Result<Value, ControlError> {
    let handle_id = params
        .get("handleId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| ControlError::new("badRequest", "missing 'handleId' parameter"))?;

    let closed = registry
        .lock()
        .map(|mut guard| guard.remove_for_owner(owner_id, handle_id))
        .unwrap_or(false);
    Ok(json!({ "closed": closed }))
}

fn canonical_string(path: &Path) -> String {
    fs::canonicalize(path)
        .unwrap_or_else(|_| PathBuf::from(path))
        .to_string_lossy()
        .into_owned()
}

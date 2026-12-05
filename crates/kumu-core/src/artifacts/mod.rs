//! Agent artifacts: snapshots an agent publishes under `~/.kumu/artifacts`.
//!
//! An artifact belongs to the agent session that produced it:
//! `<store>/<agent>/<session>/<artifact-id>/`. `artifact.json` records the agent,
//! the agent's conversation id, and the project directory the session ran in,
//! so the drawer can scope artifacts without a database table.
//!
//! The CLI is the only writer. It stages a complete directory, then renames it
//! into place so a reader never sees a half-written artifact.

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::fs;
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

mod serve;
pub use serve::{ArtifactServer, canonicalize_entry, serve_prefixed_http};

/// Directory below `~/.kumu` holding one directory per agent.
pub const STORE_DIR: &str = "artifacts";
/// Metadata file inside every artifact directory.
pub const META_FILE: &str = "artifact.json";
/// Layout version this build writes. Older layouts are not read.
pub const META_VERSION: u32 = 2;
/// Largest session id that becomes a directory name.
const MAX_SESSION_DIR: usize = 80;

/// Largest single file an artifact may contain.
pub const MAX_FILE_BYTES: u64 = 32 * 1024 * 1024;
/// Largest total payload of one artifact.
pub const MAX_TOTAL_BYTES: u64 = 64 * 1024 * 1024;
/// Most files one artifact may contain.
pub const MAX_FILES: usize = 500;

#[derive(Debug)]
pub struct ArtifactError(pub String);

impl ArtifactError {
    fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }
}

impl fmt::Display for ArtifactError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ArtifactError {}

impl From<std::io::Error> for ArtifactError {
    fn from(error: std::io::Error) -> Self {
        Self(error.to_string())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ArtifactKind {
    Markdown,
    Html,
    Text,
}

impl ArtifactKind {
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "markdown" | "md" => Some(Self::Markdown),
            "html" => Some(Self::Html),
            "text" | "txt" => Some(Self::Text),
            _ => None,
        }
    }

    pub fn from_path(path: &Path) -> Option<Self> {
        let extension = path.extension()?.to_str()?.to_ascii_lowercase();
        match extension.as_str() {
            "md" | "markdown" | "mdown" | "mkd" => Some(Self::Markdown),
            "html" | "htm" => Some(Self::Html),
            "txt" | "text" => Some(Self::Text),
            _ => None,
        }
    }

    pub fn extension(self) -> &'static str {
        match self {
            Self::Markdown => "md",
            Self::Html => "html",
            Self::Text => "txt",
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Markdown => "markdown",
            Self::Html => "html",
            Self::Text => "text",
        }
    }

    /// The kind of a document whose extension says nothing, used for stdin.
    pub fn sniff(bytes: &[u8]) -> Self {
        let head = String::from_utf8_lossy(&bytes[..bytes.len().min(4096)]);
        let trimmed = head.trim_start_matches('\u{feff}').trim_start();
        let lower = trimmed.to_ascii_lowercase();
        if lower.starts_with("<!doctype") || lower.starts_with("<html") {
            Self::Html
        } else {
            Self::Markdown
        }
    }
}

/// Which agent conversation published an artifact.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Origin {
    pub agent: String,
    pub session_id: String,
    /// The project directory the session was running in, canonical when known.
    pub project_path: String,
}

impl Origin {
    pub fn new(
        agent: impl Into<String>,
        session_id: impl Into<String>,
        project_path: impl Into<String>,
    ) -> Self {
        Self {
            agent: agent.into(),
            session_id: session_id.into(),
            project_path: project_path.into(),
        }
    }

    /// Whether the two fields that name the session are present.
    pub fn is_complete(&self) -> bool {
        !self.agent.trim().is_empty() && !self.session_id.trim().is_empty()
    }

    pub fn session_dir(&self, store: &Path) -> PathBuf {
        session_dir(store, &self.agent, &self.session_id)
    }
}

/// Grouping key the drawer uses for one agent conversation.
pub fn session_key(agent: &str, session_id: &str) -> String {
    format!("{agent}\u{0}{session_id}")
}

/// The directory that owns one agent conversation.
pub fn session_dir(store: &Path, agent: &str, session_id: &str) -> PathBuf {
    store
        .join(folder_name(agent, "agent"))
        .join(folder_name(session_id, "session"))
}

/// `$HOME/.kumu/artifacts`, the user-level store shared by every project.
pub fn store_root() -> PathBuf {
    crate::db::db_path()
        .parent()
        .map(|kumu| kumu.join(STORE_DIR))
        .unwrap_or_default()
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArtifactMeta {
    #[serde(default = "default_version")]
    pub version: u32,
    pub id: String,
    pub title: String,
    pub kind: ArtifactKind,
    /// Entry file path relative to the artifact directory.
    pub entry: String,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub updated_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub agent: String,
    #[serde(default)]
    pub session_id: String,
    #[serde(default)]
    pub project_path: String,
}

fn default_version() -> u32 {
    META_VERSION
}

/// A metadata record plus the directory it was read from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Artifact {
    pub meta: ArtifactMeta,
    pub dir: PathBuf,
}

impl Artifact {
    pub fn id(&self) -> &str {
        &self.meta.id
    }

    pub fn entry_path(&self) -> PathBuf {
        self.dir.join(&self.meta.entry)
    }

    pub fn session_key(&self) -> String {
        session_key(&self.meta.agent, &self.meta.session_id)
    }
}

/// Where an artifact's content comes from.
#[derive(Clone, Debug)]
pub enum PublishInput {
    File(PathBuf),
    Directory(PathBuf),
    Stdin(Vec<u8>),
}

#[derive(Clone, Debug)]
pub struct PublishOptions {
    /// The user-level store, not the session directory.
    pub store: PathBuf,
    pub origin: Origin,
    pub input: PublishInput,
    pub title: Option<String>,
    pub kind: Option<ArtifactKind>,
    /// Entry path when publishing a directory.
    pub entry: Option<String>,
    /// Replace an existing artifact in place, keeping its id and creation time.
    pub replace: Option<String>,
    pub tags: Vec<String>,
    /// Follow symlinks that stay inside the published directory.
    pub follow_symlinks: bool,
}

/// Publish a snapshot and return its metadata.
pub fn publish(options: PublishOptions) -> Result<Artifact, ArtifactError> {
    if !options.origin.is_complete() {
        return Err(ArtifactError::new(
            "publishing needs an agent session: run this from an agent pane",
        ));
    }
    if options.origin.project_path.trim().is_empty() {
        return Err(ArtifactError::new(
            "publishing needs a project: this pane is not attached to one",
        ));
    }
    let session = options.origin.session_dir(&options.store);
    fs::create_dir_all(&session)?;
    let project_path = canonical_project(Path::new(&options.origin.project_path));

    let previous = match options.replace.as_deref() {
        Some(id) => {
            validate_id(id)?;
            match load_meta(&session.join(id)).filter(|meta| meta.version >= META_VERSION) {
                Some(meta) => Some(meta),
                None if find(&options.store, id).is_some() => {
                    return Err(ArtifactError::new(format!(
                        "artifact {id} belongs to another agent session"
                    )));
                }
                None => {
                    return Err(ArtifactError::new(format!(
                        "artifact {id} does not exist in this session"
                    )));
                }
            }
        }
        None => None,
    };

    let id = previous
        .as_ref()
        .map(|meta| meta.id.clone())
        .unwrap_or_else(|| unique_id(&options.store, &session));

    let staging = session.join(format!(".tmp-{id}-{}", std::process::id()));
    if staging.exists() {
        fs::remove_dir_all(&staging)?;
    }
    fs::create_dir_all(&staging)?;

    let staged = match stage_input(&options, &staging) {
        Ok(staged) => staged,
        Err(error) => {
            let _ = fs::remove_dir_all(&staging);
            return Err(error);
        }
    };
    let kind = options.kind.unwrap_or(staged.kind);
    // A file or stdin is stored as `index.<extension>`. A directory keeps its
    // own layout so relative assets next to the entry still resolve.
    let mut entry = staged.entry.clone();
    if kind != staged.kind && staged.rename_by_kind {
        let from = staging.join(&staged.entry);
        let to = staging.join(format!("index.{}", kind.extension()));
        if from != to {
            fs::rename(&from, &to)?;
            remove_empty_parents(&from, &staging);
        }
        entry = format!("index.{}", kind.extension());
    }
    let entry_path = staging.join(&entry);
    let title = options
        .title
        .as_deref()
        .map(str::trim)
        .filter(|title| !title.is_empty())
        .map(str::to_string)
        .or_else(|| infer_title(&entry_path, kind))
        .or_else(|| staged.source_name.and_then(|name| file_stem_name(&name)))
        .unwrap_or_else(|| "Untitled".to_string());

    let now = now_rfc3339();
    let project_path = previous
        .as_ref()
        .map(|meta| meta.project_path.clone())
        .filter(|path| !path.trim().is_empty())
        .unwrap_or(project_path);
    let meta = ArtifactMeta {
        version: META_VERSION,
        id: id.clone(),
        title,
        kind,
        entry,
        created_at: previous
            .as_ref()
            .map(|meta| meta.created_at.clone())
            .filter(|value| !value.is_empty())
            .unwrap_or_else(|| now.clone()),
        updated_at: now,
        source: Some(staged.source),
        tags: options.tags,
        agent: options.origin.agent.trim().to_string(),
        session_id: options.origin.session_id.trim().to_string(),
        project_path,
    };

    if let Err(error) = write_meta(&staging, &meta) {
        let _ = fs::remove_dir_all(&staging);
        return Err(error);
    }

    let target = session.join(&id);
    if let Err(error) = install(&staging, &target, previous.is_some()) {
        let _ = fs::remove_dir_all(&staging);
        return Err(error);
    }

    Ok(Artifact { meta, dir: target })
}

/// Every readable artifact published from `project_path`, newest first.
pub fn scan(store: &Path, project_path: &Path) -> Vec<Artifact> {
    scan_projects(store, &[(0, project_path.to_path_buf())])
        .remove(&0)
        .unwrap_or_default()
}

/// Every readable artifact for the requested projects, grouped by project id.
/// The store is walked once regardless of how many worktrees are requested.
pub fn scan_projects(store: &Path, projects: &[(i64, PathBuf)]) -> HashMap<i64, Vec<Artifact>> {
    let mut project_ids_by_path: HashMap<String, Vec<i64>> = HashMap::new();
    for (project_id, path) in projects {
        project_ids_by_path
            .entry(canonical_project(path))
            .or_default()
            .push(*project_id);
    }

    let mut artifacts_by_project: HashMap<i64, Vec<Artifact>> = HashMap::new();
    for agent in subdirs(store) {
        for session in subdirs(&agent) {
            for dir in subdirs(&session) {
                let Some(meta) = load_meta(&dir).filter(meta_is_current) else {
                    continue;
                };
                let Some(project_ids) = project_ids_by_path.get(&meta.project_path) else {
                    continue;
                };
                let Some(artifact) = validate_artifact(&dir, meta) else {
                    continue;
                };
                for project_id in project_ids {
                    artifacts_by_project
                        .entry(*project_id)
                        .or_default()
                        .push(artifact.clone());
                }
            }
        }
    }
    for artifacts in artifacts_by_project.values_mut() {
        sort_newest_first(artifacts);
    }
    artifacts_by_project
}

/// Every readable artifact in the store, newest first.
pub fn scan_all(store: &Path) -> Vec<Artifact> {
    let mut artifacts: Vec<Artifact> = Vec::new();
    for agent in subdirs(store) {
        for session in subdirs(&agent) {
            for dir in subdirs(&session) {
                if let Some(artifact) = load_artifact(&dir) {
                    artifacts.push(artifact);
                }
            }
        }
    }
    sort_newest_first(&mut artifacts);
    artifacts
}

fn sort_newest_first(artifacts: &mut [Artifact]) {
    artifacts.sort_by(|a, b| {
        b.meta
            .updated_at
            .cmp(&a.meta.updated_at)
            .then_with(|| b.meta.id.cmp(&a.meta.id))
    });
}

/// The artifact whose directory contains `path`, when it belongs to `store`.
pub fn artifact_at(store: &Path, path: &Path) -> Option<Artifact> {
    let store = fs::canonicalize(store).ok()?;
    let path = fs::canonicalize(path).ok()?;
    let start = if path.is_dir() {
        path.as_path()
    } else {
        path.parent()?
    };
    for dir in start.ancestors() {
        if !dir.join(META_FILE).is_file() {
            continue;
        }
        return dir
            .starts_with(&store)
            .then(|| load_artifact(dir))
            .flatten();
    }
    None
}

/// The one artifact with this id, wherever its session lives.
pub fn find(store: &Path, id: &str) -> Option<Artifact> {
    validate_id(id).ok()?;
    for agent in subdirs(store) {
        for session in subdirs(&agent) {
            if let Some(artifact) = load_artifact(&session.join(id)) {
                return Some(artifact);
            }
        }
    }
    None
}

/// Move one artifact directory to the macOS Trash.
pub fn move_to_trash(store: &Path, id: &str) -> Result<PathBuf, ArtifactError> {
    let artifact = find(store, id)
        .ok_or_else(|| ArtifactError::new(format!("artifact {id} does not exist")))?;
    let dir = artifact.dir.clone();
    let trashed = trash_path(&dir)?;
    // A session that lost its last artifact leaves empty folders behind.
    remove_empty_parents(&dir, store);
    Ok(trashed)
}

#[cfg(target_os = "macos")]
fn trash_path(path: &Path) -> Result<PathBuf, ArtifactError> {
    use objc2_foundation::{NSFileManager, NSString, NSURL};

    let manager = NSFileManager::defaultManager();
    let url = NSURL::fileURLWithPath(&NSString::from_str(&path.to_string_lossy()));
    let mut resulting: Option<objc2::rc::Retained<NSURL>> = None;
    manager
        .trashItemAtURL_resultingItemURL_error(&url, Some(&mut resulting))
        .map_err(|error| {
            ArtifactError::new(format!("could not move artifact to Trash: {error}"))
        })?;
    Ok(resulting.and_then(|url| url.path()).map_or_else(
        || path.to_path_buf(),
        |path| PathBuf::from(path.to_string()),
    ))
}

#[cfg(not(target_os = "macos"))]
fn trash_path(path: &Path) -> Result<PathBuf, ArtifactError> {
    fs::remove_dir_all(path)?;
    Ok(path.to_path_buf())
}

struct Staged {
    entry: String,
    kind: ArtifactKind,
    source: String,
    source_name: Option<String>,
    /// Whether the entry lives at `index.<ext>` and may be renamed when an
    /// explicit `--kind` disagrees with the source extension.
    rename_by_kind: bool,
}

fn stage_input(options: &PublishOptions, staging: &Path) -> Result<Staged, ArtifactError> {
    match &options.input {
        PublishInput::Stdin(bytes) => {
            if bytes.len() as u64 > MAX_FILE_BYTES {
                return Err(ArtifactError::new(format!(
                    "stdin is {} MB; the limit is {} MB",
                    bytes.len() / (1024 * 1024),
                    MAX_FILE_BYTES / (1024 * 1024)
                )));
            }
            let kind = options.kind.unwrap_or_else(|| ArtifactKind::sniff(bytes));
            let entry = format!("index.{}", kind.extension());
            fs::write(staging.join(&entry), bytes)?;
            Ok(Staged {
                entry,
                kind,
                source: "stdin".into(),
                source_name: None,
                rename_by_kind: true,
            })
        }
        PublishInput::File(source) => {
            let source = fs::canonicalize(source).map_err(|error| {
                ArtifactError::new(format!("{} is not readable: {error}", source.display()))
            })?;
            if !source.is_file() {
                return Err(ArtifactError::new(format!(
                    "{} is not a file",
                    source.display()
                )));
            }
            let size = fs::metadata(&source)?.len();
            if size > MAX_FILE_BYTES {
                return Err(ArtifactError::new(format!(
                    "{} is {} MB; the limit is {} MB",
                    source.display(),
                    size / (1024 * 1024),
                    MAX_FILE_BYTES / (1024 * 1024)
                )));
            }
            let kind = options
                .kind
                .or_else(|| ArtifactKind::from_path(&source))
                .unwrap_or_else(|| {
                    if source.extension().is_none() {
                        sniff_file(&source)
                    } else {
                        ArtifactKind::Text
                    }
                });
            let entry = format!("index.{}", kind.extension());
            fs::copy(&source, staging.join(&entry))?;
            Ok(Staged {
                entry,
                kind,
                source: source.to_string_lossy().into_owned(),
                source_name: source
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned()),
                rename_by_kind: true,
            })
        }
        PublishInput::Directory(source) => {
            let source = fs::canonicalize(source).map_err(|error| {
                ArtifactError::new(format!("{} is not readable: {error}", source.display()))
            })?;
            if !source.is_dir() {
                return Err(ArtifactError::new(format!(
                    "{} is not a directory",
                    source.display()
                )));
            }
            let entry = directory_entry(&source, options.entry.as_deref())?;
            let kind = options
                .kind
                .or_else(|| ArtifactKind::from_path(&entry))
                .unwrap_or(ArtifactKind::Text);
            let mut budget = Budget::default();
            let mut visited = HashSet::new();
            copy_dir(
                &source,
                &source,
                staging,
                options.follow_symlinks,
                &mut budget,
                &mut visited,
            )?;
            let entry_name = entry.to_string_lossy().replace('\\', "/");
            if !staging.join(&entry_name).is_file() {
                return Err(ArtifactError::new(format!(
                    "entry {entry_name} was skipped (it may be a symlink outside the directory)"
                )));
            }
            Ok(Staged {
                entry: entry_name,
                kind,
                source: source.to_string_lossy().into_owned(),
                source_name: Some(source.file_name().map_or_else(
                    || "directory".to_string(),
                    |name| name.to_string_lossy().into_owned(),
                )),
                rename_by_kind: false,
            })
        }
    }
}

/// The entry file of a published directory, relative to that directory.
fn directory_entry(source: &Path, explicit: Option<&str>) -> Result<PathBuf, ArtifactError> {
    if let Some(explicit) = explicit {
        let entry = safe_relative(explicit)
            .ok_or_else(|| ArtifactError::new(format!("invalid entry path: {explicit}")))?;
        if !source.join(&entry).is_file() {
            return Err(ArtifactError::new(format!(
                "entry {explicit} does not exist in {}",
                source.display()
            )));
        }
        return Ok(entry);
    }
    for candidate in ["index.html", "index.htm", "index.md", "index.txt"] {
        if source.join(candidate).is_file() {
            return Ok(PathBuf::from(candidate));
        }
    }
    let mut fallback = None;
    if let Ok(entries) = fs::read_dir(source) {
        for entry in entries.filter_map(Result::ok) {
            let path = entry.path();
            if !path.is_file() {
                continue;
            }
            if ArtifactKind::from_path(&path).is_some() {
                fallback = Some(PathBuf::from(entry.file_name()));
                break;
            }
        }
    }
    fallback.ok_or_else(|| {
        ArtifactError::new(format!(
            "{} has no index.html, index.md, or other document entry; pass --entry",
            source.display()
        ))
    })
}

#[derive(Default)]
struct Budget {
    files: usize,
    bytes: u64,
}

fn copy_dir(
    root: &Path,
    source: &Path,
    target: &Path,
    follow_symlinks: bool,
    budget: &mut Budget,
    visited: &mut HashSet<PathBuf>,
) -> Result<(), ArtifactError> {
    if !visited.insert(source.to_path_buf()) {
        return Ok(());
    }
    for entry in fs::read_dir(source)? {
        let entry = entry?;
        let from = entry.path();
        let name = entry.file_name();
        let to = target.join(&name);
        let metadata = fs::symlink_metadata(&from)?;
        if metadata.file_type().is_symlink() {
            if !follow_symlinks {
                eprintln!("kumu: skipped symlink {}", from.display());
                continue;
            }
            let resolved = fs::canonicalize(&from)?;
            if !resolved.starts_with(root) {
                eprintln!("kumu: skipped symlink outside source {}", from.display());
                continue;
            }
            let resolved_meta = fs::metadata(&resolved)?;
            if resolved_meta.is_dir() {
                fs::create_dir_all(&to)?;
                copy_dir(root, &resolved, &to, follow_symlinks, budget, visited)?;
            } else if resolved_meta.is_file() {
                copy_file(&resolved, &to, budget)?;
            }
            continue;
        }
        if metadata.is_dir() {
            fs::create_dir_all(&to)?;
            copy_dir(root, &from, &to, follow_symlinks, budget, visited)?;
            continue;
        }
        if metadata.is_file() {
            copy_file(&from, &to, budget)?;
        }
    }
    Ok(())
}

fn sniff_file(path: &Path) -> ArtifactKind {
    let Ok(mut file) = fs::File::open(path) else {
        return ArtifactKind::Markdown;
    };
    let mut head = [0u8; 4096];
    let read = file.read(&mut head).unwrap_or(0);
    ArtifactKind::sniff(&head[..read])
}

fn copy_file(from: &Path, to: &Path, budget: &mut Budget) -> Result<(), ArtifactError> {
    let size = fs::metadata(from)?.len();
    if size > MAX_FILE_BYTES {
        return Err(ArtifactError::new(format!(
            "{} is {} MB; the limit is {} MB",
            from.display(),
            size / (1024 * 1024),
            MAX_FILE_BYTES / (1024 * 1024)
        )));
    }
    budget.files += 1;
    budget.bytes = budget.bytes.saturating_add(size);
    if budget.files > MAX_FILES {
        return Err(ArtifactError::new(format!(
            "artifact has more than {MAX_FILES} files"
        )));
    }
    if budget.bytes > MAX_TOTAL_BYTES {
        return Err(ArtifactError::new(format!(
            "artifact is larger than {} MB",
            MAX_TOTAL_BYTES / (1024 * 1024)
        )));
    }
    fs::copy(from, to)?;
    Ok(())
}

fn write_meta(dir: &Path, meta: &ArtifactMeta) -> Result<(), ArtifactError> {
    let bytes =
        serde_json::to_vec_pretty(meta).map_err(|error| ArtifactError::new(error.to_string()))?;
    let mut file = fs::File::create(dir.join(META_FILE))?;
    file.write_all(&bytes)?;
    file.sync_all()?;
    Ok(())
}

fn load_artifact(dir: &Path) -> Option<Artifact> {
    let meta = load_meta(dir).filter(meta_is_current)?;
    validate_artifact(dir, meta)
}

fn meta_is_current(meta: &ArtifactMeta) -> bool {
    meta.version >= META_VERSION
        && !meta.id.is_empty()
        && !meta.agent.is_empty()
        && !meta.session_id.is_empty()
}

/// The entry a reader can actually open; anything escaping the directory is
/// treated as a broken artifact rather than a readable one.
fn validate_artifact(dir: &Path, meta: ArtifactMeta) -> Option<Artifact> {
    safe_entry(dir, &meta.entry)
        .filter(|path| path.is_file())
        .map(|_| Artifact {
            meta,
            dir: dir.to_path_buf(),
        })
}

fn load_meta(dir: &Path) -> Option<ArtifactMeta> {
    let bytes = fs::read(dir.join(META_FILE)).ok()?;
    serde_json::from_slice(&bytes).ok()
}

/// The immediate subdirectories that are not staging or backups.
fn subdirs(path: &Path) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(path) else {
        return Vec::new();
    };
    entries
        .filter_map(Result::ok)
        .filter(|entry| entry.file_type().is_ok_and(|ty| ty.is_dir()))
        .filter_map(|entry| {
            let name = entry.file_name();
            let name = name.to_str()?;
            if name.starts_with('.') || name.contains(".tmp-") || name.contains(".bak-") {
                return None;
            }
            Some(entry.path())
        })
        .collect()
}

fn install(staging: &Path, target: &Path, replace: bool) -> Result<(), ArtifactError> {
    if !replace || !target.exists() {
        fs::rename(staging, target)?;
        return Ok(());
    }
    #[cfg(target_os = "macos")]
    if swap_dirs(staging, target).is_ok() {
        // `RENAME_SWAP` leaves the previous directory at `staging`.
        let _ = fs::remove_dir_all(staging);
        return Ok(());
    }
    let backup = target.with_file_name(format!(
        ".bak-{}-{}",
        target
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("artifact"),
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&backup);
    fs::rename(target, &backup)?;
    match fs::rename(staging, target) {
        Ok(()) => {
            let _ = fs::remove_dir_all(&backup);
            Ok(())
        }
        Err(error) => {
            if let Err(restore) = fs::rename(&backup, target) {
                // The new content never landed and the old one could not be
                // put back; name both so a failed replacement is diagnosable.
                eprintln!(
                    "[artifacts] could not restore {} from {}: {restore}",
                    target.display(),
                    backup.display()
                );
            }
            Err(error.into())
        }
    }
}

#[cfg(target_os = "macos")]
fn swap_dirs(a: &Path, b: &Path) -> std::io::Result<()> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;

    let a = CString::new(a.as_os_str().as_bytes())?;
    let b = CString::new(b.as_os_str().as_bytes())?;
    // SAFETY: both paths are valid NUL-terminated strings and the call only
    // exchanges the two directory entries.
    let result = unsafe {
        libc::renameatx_np(
            libc::AT_FDCWD,
            a.as_ptr(),
            libc::AT_FDCWD,
            b.as_ptr(),
            libc::RENAME_SWAP,
        )
    };
    if result == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

fn remove_empty_parents(path: &Path, stop: &Path) {
    let mut parent = path.parent();
    while let Some(dir) = parent {
        if dir == stop || !dir.starts_with(stop) {
            break;
        }
        if fs::remove_dir(dir).is_err() {
            break;
        }
        parent = dir.parent();
    }
}

fn unique_id(store: &Path, session: &Path) -> String {
    let stamp = chrono::Utc::now().format("%Y%m%d-%H%M%S").to_string();
    for _ in 0..32 {
        let candidate = format!("{stamp}-{}", random_hex(2));
        if !session.join(&candidate).exists()
            && !session
                .join(format!(".tmp-{candidate}-{}", std::process::id()))
                .exists()
            && find(store, &candidate).is_none()
        {
            return candidate;
        }
    }
    format!("{stamp}-{}", std::process::id())
}

fn random_hex(bytes: usize) -> String {
    let mut data = vec![0u8; bytes];
    if fs::File::open("/dev/urandom")
        .and_then(|mut file| file.read_exact(&mut data))
        .is_err()
    {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.subsec_nanos())
            .unwrap_or(0);
        let seed = nanos ^ std::process::id();
        for (index, byte) in data.iter_mut().enumerate() {
            *byte = ((seed >> (index * 8)) & 0xff) as u8;
        }
    }
    let mut out = String::with_capacity(bytes * 2);
    for byte in data {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

fn now_rfc3339() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

fn validate_id(id: &str) -> Result<(), ArtifactError> {
    let valid = !id.is_empty()
        && !id.starts_with('.')
        && id
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '-' || ch == '_');
    if valid {
        Ok(())
    } else {
        Err(ArtifactError::new(format!("invalid artifact id: {id}")))
    }
}

/// A directory name for an agent or session id.
///
/// Session ids come from agents and can contain any character; the folder keeps
/// what is safe, and appends a short hash whenever it had to change or shorten
/// the id so two sessions cannot collapse into one directory.
fn folder_name(value: &str, fallback: &str) -> String {
    let mut safe = String::with_capacity(value.len());
    for ch in value.chars() {
        if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' || ch == '.' {
            safe.push(ch);
        } else {
            safe.push('-');
        }
    }
    let safe = safe.trim_matches(['-', '.']);
    if safe.is_empty() {
        return if value.is_empty() {
            fallback.to_string()
        } else {
            format!("{fallback}-{}", short_hash(value))
        };
    }
    let safe = if safe.len() > MAX_SESSION_DIR {
        &safe[..MAX_SESSION_DIR]
    } else {
        safe
    };
    if safe == value {
        safe.to_string()
    } else {
        format!("{safe}-{}", short_hash(value))
    }
}

fn short_hash(value: &str) -> String {
    let mut hash: u32 = 0x811c_9dc5;
    for byte in value.as_bytes() {
        hash ^= u32::from(*byte);
        hash = hash.wrapping_mul(0x0100_0193);
    }
    format!("{hash:08x}")
}

fn canonical_project(project_path: &Path) -> String {
    if project_path.as_os_str().is_empty() {
        return String::new();
    }
    fs::canonicalize(project_path)
        .map(|path| path.to_string_lossy().into_owned())
        .unwrap_or_else(|_| project_path.to_string_lossy().into_owned())
}

/// A relative path with no `.`/`..`/root components.
fn safe_relative(path: &str) -> Option<PathBuf> {
    let path = Path::new(path);
    if path.as_os_str().is_empty() || path.is_absolute() {
        return None;
    }
    if path
        .components()
        .any(|component| !matches!(component, Component::Normal(_)))
    {
        return None;
    }
    Some(path.to_path_buf())
}

/// Resolve an entry path inside `dir`, refusing anything that escapes it.
fn safe_entry(dir: &Path, entry: &str) -> Option<PathBuf> {
    let relative = safe_relative(entry)?;
    let root = fs::canonicalize(dir).ok()?;
    let path = fs::canonicalize(dir.join(relative)).ok()?;
    path.starts_with(&root).then_some(path)
}

fn infer_title(entry: &Path, kind: ArtifactKind) -> Option<String> {
    let mut file = fs::File::open(entry).ok()?;
    let mut buffer = vec![0u8; 64 * 1024];
    let read = file.read(&mut buffer).ok()?;
    let text = String::from_utf8_lossy(&buffer[..read]);
    let title = match kind {
        ArtifactKind::Markdown => text.lines().find_map(|line| {
            let line = line.trim();
            let heading = line.strip_prefix("# ")?.trim();
            (!heading.is_empty()).then(|| heading.trim_end_matches('#').trim().to_string())
        }),
        ArtifactKind::Html => {
            let lower = text.to_ascii_lowercase();
            let start = lower.find("<title")?;
            let open = start + lower[start..].find('>')? + 1;
            let close = lower[open..].find("</title>")? + open;
            let title = text[open..close]
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ");
            (!title.is_empty()).then_some(title)
        }
        ArtifactKind::Text => text
            .lines()
            .map(str::trim)
            .find(|line| !line.is_empty())
            .map(str::to_string),
    }?;
    let title = title.trim();
    if title.is_empty() {
        None
    } else {
        Some(title.chars().take(120).collect())
    }
}

fn file_stem_name(name: &str) -> Option<String> {
    let stem = Path::new(name).file_stem()?.to_string_lossy();
    let stem = stem.trim();
    (!stem.is_empty() && stem != "index").then(|| stem.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    struct TempStore(PathBuf);

    impl TempStore {
        fn new() -> Self {
            static NEXT: AtomicU64 = AtomicU64::new(1);
            let dir = std::env::temp_dir().join(format!(
                "kumu-artifact-test-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir_all(&dir).expect("create temp store");
            Self(dir)
        }
    }

    impl Drop for TempStore {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn origin() -> Origin {
        Origin::new(
            "claude",
            "sess-1",
            fs::canonicalize(std::env::temp_dir())
                .unwrap()
                .to_string_lossy()
                .into_owned(),
        )
    }

    fn options(store: &Path, input: PublishInput) -> PublishOptions {
        PublishOptions {
            store: store.to_path_buf(),
            origin: origin(),
            input,
            title: None,
            kind: None,
            entry: None,
            replace: None,
            tags: Vec::new(),
            follow_symlinks: false,
        }
    }

    #[test]
    fn folder_names_stay_safe_and_distinct() {
        assert_eq!(folder_name("sess-1", "session"), "sess-1");
        assert_eq!(
            folder_name("a/b", "session"),
            format!("a-b-{}", short_hash("a/b"))
        );
        assert_eq!(folder_name("", "session"), "session");
        assert_eq!(
            folder_name("---", "session"),
            format!("session-{}", short_hash("---"))
        );
        assert_ne!(folder_name("a/b", "session"), folder_name("a:b", "session"));
    }

    #[test]
    fn stdin_sniffs_html_and_markdown() {
        assert_eq!(
            ArtifactKind::sniff(b"  <!doctype html><html></html>"),
            ArtifactKind::Html
        );
        assert_eq!(ArtifactKind::sniff(b"# Plan"), ArtifactKind::Markdown);
    }

    #[test]
    fn publish_requires_a_session() {
        let store = TempStore::new();
        let mut incomplete = options(&store.0, PublishInput::Stdin(b"# Plan".to_vec()));
        incomplete.origin.session_id.clear();
        assert!(publish(incomplete).is_err());
    }

    #[test]
    fn publish_writes_the_session_layout_and_metadata() {
        let store = TempStore::new();
        let source = store.0.join("plan.md");
        fs::write(&source, "# Login redesign\n\nBody").expect("write source");
        let artifact = publish(options(&store.0, PublishInput::File(source))).expect("publish");
        assert_eq!(artifact.meta.title, "Login redesign");
        assert_eq!(artifact.meta.kind, ArtifactKind::Markdown);
        assert_eq!(artifact.meta.entry, "index.md");
        assert_eq!(artifact.meta.agent, "claude");
        assert_eq!(artifact.meta.session_id, "sess-1");
        assert!(artifact.entry_path().is_file());
        assert!(
            artifact
                .dir
                .starts_with(store.0.join("claude").join("sess-1"))
        );
        assert_eq!(
            scan(&store.0, Path::new(&artifact.meta.project_path)).len(),
            1
        );
        assert!(scan(&store.0, Path::new("/somewhere/else")).is_empty());
        assert_eq!(
            find(&store.0, artifact.id()).map(|a| a.meta),
            Some(artifact.meta)
        );
    }

    #[test]
    fn scan_projects_groups_artifacts_by_project_path() {
        let store = TempStore::new();
        let mut first = options(&store.0, PublishInput::Stdin(b"# First".to_vec()));
        first.origin = Origin::new("claude", "first-session", "/repo/first");
        publish(first).expect("publish first project artifact");

        let mut second = options(&store.0, PublishInput::Stdin(b"# Second".to_vec()));
        second.origin = Origin::new("codex", "second-session", "/repo/second");
        publish(second).expect("publish second project artifact");

        let by_project = scan_projects(
            &store.0,
            &[
                (1, PathBuf::from("/repo/first")),
                (2, PathBuf::from("/repo/second")),
            ],
        );
        assert_eq!(by_project.get(&1).map(Vec::len), Some(1));
        assert_eq!(by_project.get(&2).map(Vec::len), Some(1));
        assert_eq!(by_project[&1][0].meta.project_path, "/repo/first");
        assert_eq!(by_project[&2][0].meta.project_path, "/repo/second");
    }

    #[test]
    fn replace_keeps_id_created_at_and_origin() {
        let store = TempStore::new();
        let first = publish(options(&store.0, PublishInput::Stdin(b"# One".to_vec()))).unwrap();
        let mut next = options(&store.0, PublishInput::Stdin(b"# Two".to_vec()));
        next.origin.project_path = "/somewhere/else".to_string();
        next.replace = Some(first.id().to_string());
        let replaced = publish(next).expect("replace");
        assert_eq!(replaced.id(), first.id());
        assert_eq!(replaced.meta.created_at, first.meta.created_at);
        assert_eq!(replaced.meta.agent, first.meta.agent);
        assert_eq!(replaced.meta.session_id, first.meta.session_id);
        assert_eq!(replaced.meta.project_path, first.meta.project_path);
        assert_eq!(replaced.meta.title, "Two");
        assert_eq!(scan(&store.0, Path::new(&first.meta.project_path)).len(), 1);
    }

    #[test]
    fn replace_cannot_reach_another_session() {
        let store = TempStore::new();
        let first = publish(options(&store.0, PublishInput::Stdin(b"# One".to_vec()))).unwrap();
        let mut next = options(&store.0, PublishInput::Stdin(b"# Two".to_vec()));
        next.origin = Origin::new("claude", "sess-2", first.meta.project_path.clone());
        next.replace = Some(first.id().to_string());
        let error = publish(next).expect_err("must refuse a foreign artifact");
        assert!(error.to_string().contains("another agent session"));
    }

    #[test]
    fn directory_publish_skips_symlinks_by_default() {
        let store = TempStore::new();
        let source = store.0.join("site");
        fs::create_dir_all(&source).unwrap();
        fs::write(source.join("index.html"), "<title>Site</title>").unwrap();
        fs::write(store.0.join("secret.md"), "outside").unwrap();
        std::os::unix::fs::symlink(store.0.join("secret.md"), source.join("linked.md")).unwrap();
        let artifact =
            publish(options(&store.0, PublishInput::Directory(source))).expect("publish");
        assert_eq!(artifact.meta.kind, ArtifactKind::Html);
        assert!(artifact.dir.join("index.html").is_file());
        assert!(!artifact.dir.join("linked.md").exists());
    }

    #[test]
    fn explicit_kind_keeps_a_directory_entry_in_place() {
        let store = TempStore::new();
        let source = store.0.join("site");
        fs::create_dir_all(source.join("sub")).unwrap();
        fs::create_dir_all(source.join("assets")).unwrap();
        fs::write(source.join("sub/page.html"), "<title>Page</title>").unwrap();
        fs::write(source.join("assets/style.css"), "body{}").unwrap();
        let mut options = options(&store.0, PublishInput::Directory(source));
        options.entry = Some("sub/page.html".into());
        options.kind = Some(ArtifactKind::Markdown);
        let artifact = publish(options).expect("publish");
        assert_eq!(artifact.meta.kind, ArtifactKind::Markdown);
        assert_eq!(artifact.meta.entry, "sub/page.html");
        assert!(artifact.dir.join("sub/page.html").is_file());
        assert!(artifact.dir.join("assets/style.css").is_file());
    }

    #[test]
    fn scan_ignores_staging_and_broken_metadata() {
        let store = TempStore::new();
        let session = session_dir(&store.0, "claude", "sess-1");
        fs::create_dir_all(session.join(".tmp-broken-1")).unwrap();
        fs::create_dir_all(session.join("broken")).unwrap();
        fs::write(session.join("broken").join(META_FILE), "{not json").unwrap();
        assert!(scan(&store.0, Path::new(&origin().project_path)).is_empty());
    }

    #[test]
    fn entry_outside_the_artifact_is_rejected() {
        let store = TempStore::new();
        let artifact = publish(options(&store.0, PublishInput::Stdin(b"# Plan".to_vec()))).unwrap();
        assert!(safe_entry(&artifact.dir, "../outside.md").is_none());
        assert!(safe_entry(&artifact.dir, &artifact.meta.entry).is_some());
    }

    #[test]
    fn directory_publish_enforces_file_count_limit() {
        let store = TempStore::new();
        let source = store.0.join("many");
        fs::create_dir_all(&source).unwrap();
        fs::write(source.join("index.html"), "<title>Many</title>").unwrap();
        for index in 0..MAX_FILES {
            fs::write(source.join(format!("f{index}.txt")), "x").unwrap();
        }
        let error = publish(options(&store.0, PublishInput::Directory(source)))
            .expect_err("must reject directories exceeding MAX_FILES");
        assert!(error.to_string().contains(&MAX_FILES.to_string()));
    }
}

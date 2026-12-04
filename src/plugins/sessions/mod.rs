//! Sessions drawer: per-project index of live and resumable agent conversations.
//!
//! Combines durable rows from SQLite (`agent_sessions`) with live pane state
//! from `PluginHost` and published artifact counts under `<project>/.kumu`.
//! The drawer covers every Kumu-attached worktree in the repository and groups
//! its conversations by the branch checked out in that worktree.

mod view;

#[cfg(test)]
mod tests;

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::Duration;

use chrono::{DateTime, Local, NaiveDateTime, TimeZone, Utc};
use futures::StreamExt;
use futures::channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};
use gpui::{
    App, AppContext, ClipboardItem, Context, Entity, IntoElement, ParentElement, Render, Styled,
    Subscription, Task, Window, div,
};
use nsh_platform_gpui::{AppOptions, AppView, Root};

use super::{PaneTarget, Plugin, PluginHost, PluginProject, SessionMutation, SessionOpenRequest};
use crate::agent::{AGENTS, AgentState, installed, launch::launch_args};
use crate::artifacts::{self, Artifact};
use crate::db::AgentSessionRecord;
use crate::nsh_ui::mount::MountRegistry;
use crate::nsh_ui::theme::{appearance, nsh_theme};
use crate::theme::KumuTheme;

/// Plugin registry id and title-bar key.
pub const ID: &str = "sessions";
const TITLE: &str = "会话";
const ICON: &str = "icons/history.svg";

/// Only advances relative-time labels and catches edits made outside Kumu.
/// Pane/session changes arrive through `Plugin::sync_live` instead.
const REFRESH_INTERVAL: Duration = Duration::from_secs(15);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum SessionFilter {
    #[default]
    All,
    Pinned,
    WithArtifacts,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct InstalledAgentOption {
    pub(super) id: String,
    pub(super) name: String,
}

impl SessionRow {
    /// Only a conversation that is not running can be hidden from the list;
    /// hiding a live one would just make the row reappear from its pane.
    pub(super) fn can_dismiss(&self) -> bool {
        !self.online && !self.session_id.is_empty()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct SessionRow {
    /// Unique UI identity: `"<project>:<agent>:<session>"` or `"live-pane:<project>:<pane>"`.
    pub(super) key: String,
    pub(super) project_id: i64,
    pub(super) agent: String,
    pub(super) agent_name: String,
    pub(super) agent_logo: Option<&'static str>,
    /// Empty only for transient live panes that have not reported a session id yet.
    pub(super) session_id: String,
    /// The artifact key (`agent-session:<id>`); empty when there is no session.
    pub(super) session_key: String,
    pub(super) cwd: String,
    pub(super) workspace_name: String,
    pub(super) subdir: Option<String>,
    pub(super) title: String,
    pub(super) pinned: bool,
    pub(super) online: bool,
    pub(super) focused: bool,
    /// A status change the user has not looked at yet.
    pub(super) unseen: bool,
    pub(super) pane: Option<u64>,
    pub(super) tab_name: Option<String>,
    pub(super) state: Option<AgentState>,
    pub(super) artifact_count: usize,
    pub(super) artifact_paths: Vec<PathBuf>,
    /// Unix seconds of the last activity; orders rows that share a state.
    pub(super) activity: i64,
    pub(super) time_label: String,
    pub(super) resume_cmd: String,
    /// Branch checked out by the worktree this row belongs to.
    pub(super) branch_name: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct SessionGroup {
    /// Stable identity for folding and tests.
    pub(super) key: String,
    pub(super) title: String,
    /// Only the selected worktree is expanded by default in the all-sessions view.
    pub(super) default_expanded: bool,
    /// Marks the worktree selected in Kumu's project sidebar.
    pub(super) is_current: bool,
    /// False for project-directory fallback labels that are not Git branches.
    pub(super) has_branch: bool,
    pub(super) rows: Vec<SessionRow>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct SessionCounts {
    pub(super) all: usize,
    pub(super) pinned: usize,
    pub(super) with_artifacts: usize,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct SessionsSnapshot {
    pub(super) project_id: Option<i64>,
    pub(super) loaded: bool,
    pub(super) filter: SessionFilter,
    pub(super) groups: Vec<SessionGroup>,
    pub(super) counts: SessionCounts,
    pub(super) workspace_count: usize,
    pub(super) total: usize,
    pub(super) installed_agents: Vec<InstalledAgentOption>,
}

#[derive(Clone, Debug)]
pub(super) enum SessionsAction {
    Reload,
    SetQuery(String),
    SetFilter(SessionFilter),
    ActivateRow { key: String, new_tab: bool },
    TogglePin(String),
    Rename { key: String, title: String },
    Remove(String),
    Handoff { key: String, target_agent: String },
    NewAgentPane(String),
    OpenArtifacts { key: String },
    CopyText(String),
    ClosePanel,
}

pub(super) struct SessionsMount {
    pub(super) initial: SessionsSnapshot,
    pub(super) events_rx: UnboundedReceiver<SessionsSnapshot>,
    pub(super) actions_tx: UnboundedSender<SessionsAction>,
}

static MOUNTS: MountRegistry<SessionsMount> = MountRegistry::new();

pub(super) fn register_mount(mount: SessionsMount) -> u64 {
    MOUNTS.register(mount)
}

pub(super) fn take_mount(id: u64) -> Option<SessionsMount> {
    MOUNTS.take(id)
}

pub struct SessionsPanel {
    mount_id: u64,
    project: Option<PluginProject>,
    artifacts: HashMap<i64, Vec<Artifact>>,
    artifact_projects: HashSet<i64>,
    artifact_gen: u64,
    loading_artifacts: bool,
    artifacts_dirty: bool,
    query: String,
    filter: SessionFilter,
    last_rows: HashMap<String, SessionRow>,
    last_snapshot: Option<SessionsSnapshot>,
    installed_agents: Vec<InstalledAgentOption>,
    host: PluginHost,
    app_view: Entity<AppView>,
    events_tx: UnboundedSender<SessionsSnapshot>,
    _theme_sub: Subscription,
    _actions_task: Task<()>,
}

impl Drop for SessionsPanel {
    fn drop(&mut self) {
        let _ = take_mount(self.mount_id);
    }
}

impl Plugin for SessionsPanel {
    const ID: &'static str = ID;
    const TITLE: &'static str = TITLE;
    const ICON: &'static str = ICON;

    fn new(
        project: Option<PluginProject>,
        host: PluginHost,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let (events_tx, events_rx) = unbounded::<SessionsSnapshot>();
        let (actions_tx, mut actions_rx) = unbounded::<SessionsAction>();

        let initial = SessionsSnapshot {
            project_id: project.as_ref().map(|p| p.id),
            ..Default::default()
        };
        let mount_id = register_mount(SessionsMount {
            initial,
            events_rx,
            actions_tx,
        });

        let kumu_theme = KumuTheme::global(cx);
        let initial_theme = nsh_theme(kumu_theme);
        let initial_appearance = appearance(kumu_theme.mode);
        let app_view = cx.new(|cx| {
            let options = AppOptions {
                title: "Kumu Sessions".to_owned(),
                ..Default::default()
            };
            let view = AppView::new(options, window, cx);
            view.set_theme(Some(initial_theme), cx);
            view.set_appearance(initial_appearance, cx);
            view.load(nsh_platform_gpui::App::Rust(
                Root::new::<view::SessionsRoot>(move || view::SessionsRootProps {
                    mount_id: mount_id.into(),
                }),
            ));
            view
        });

        let theme_sub = cx.observe_global::<KumuTheme>(|panel: &mut Self, cx| {
            let kumu_theme = KumuTheme::global(cx);
            let (mapped, mode) = (nsh_theme(kumu_theme), appearance(kumu_theme.mode));
            panel.app_view.update(cx, |view, cx| {
                view.set_theme(Some(mapped), cx);
                view.set_appearance(mode, cx);
            });
        });

        let actions_task = cx.spawn_in(window, async move |this, cx| {
            while let Some(action) = actions_rx.next().await {
                let mut deferred_open: Option<(PluginHost, SessionOpenRequest)> = None;
                let mut deferred_mutation: Option<(PluginHost, SessionMutation)> = None;

                let ok = this.update_in(cx, |panel, _window, cx| match action {
                    SessionsAction::Reload => {
                        panel.scan_artifacts(cx);
                        panel.push_snapshot(cx);
                        deferred_open =
                            Some((panel.host.clone(), SessionOpenRequest::RescanSessions));
                    }
                    SessionsAction::SetQuery(query) => {
                        panel.query = query;
                        panel.push_snapshot(cx);
                    }
                    SessionsAction::SetFilter(filter) => {
                        panel.filter = filter;
                        panel.push_snapshot(cx);
                    }
                    SessionsAction::ActivateRow { key, new_tab } => {
                        if let Some(row) = panel.last_rows.get(&key) {
                            let req = if let Some(pane) = row.pane {
                                SessionOpenRequest::FocusPane(pane)
                            } else if !row.session_id.is_empty() {
                                SessionOpenRequest::Resume {
                                    project_id: row.project_id,
                                    agent: row.agent.clone(),
                                    session_id: row.session_id.clone(),
                                    cwd: row.cwd.clone(),
                                    new_tab,
                                }
                            } else {
                                return;
                            };
                            deferred_open = Some((panel.host.clone(), req));
                        }
                    }
                    SessionsAction::TogglePin(key) => {
                        if let Some(row) = panel.last_rows.get(&key)
                            && !row.session_id.is_empty()
                        {
                            deferred_mutation = Some((
                                panel.host.clone(),
                                SessionMutation::SetPinned {
                                    project_id: row.project_id,
                                    agent: row.agent.clone(),
                                    session_id: row.session_id.clone(),
                                    pinned: !row.pinned,
                                },
                            ));
                        }
                    }
                    SessionsAction::Rename { key, title } => {
                        if let Some(row) = panel.last_rows.get(&key)
                            && !row.session_id.is_empty()
                        {
                            deferred_mutation = Some((
                                panel.host.clone(),
                                SessionMutation::Rename {
                                    project_id: row.project_id,
                                    agent: row.agent.clone(),
                                    session_id: row.session_id.clone(),
                                    title,
                                },
                            ));
                        }
                    }
                    SessionsAction::Remove(key) => {
                        if let Some(row) = panel.last_rows.get(&key)
                            && row.can_dismiss()
                        {
                            deferred_mutation = Some((
                                panel.host.clone(),
                                SessionMutation::Delete {
                                    project_id: row.project_id,
                                    agent: row.agent.clone(),
                                    session_id: row.session_id.clone(),
                                },
                            ));
                        }
                    }
                    SessionsAction::Handoff { key, target_agent } => {
                        if let Some(row) = panel.last_rows.get(&key) {
                            let prompt = build_handoff_prompt(row);
                            // A conversation from another worktree hands off
                            // into this one, so the new agent starts here.
                            let (project_id, cwd) = match &panel.project {
                                Some(current) if current.id != row.project_id => {
                                    (current.id, String::new())
                                }
                                Some(_) => (row.project_id, row.cwd.clone()),
                                None => return,
                            };
                            deferred_open = Some((
                                panel.host.clone(),
                                SessionOpenRequest::Handoff {
                                    project_id,
                                    target_agent,
                                    cwd,
                                    context_prompt: prompt,
                                },
                            ));
                        }
                    }
                    SessionsAction::NewAgentPane(agent) => {
                        if let Some(proj) = &panel.project {
                            deferred_open = Some((
                                panel.host.clone(),
                                SessionOpenRequest::NewAgentSplit {
                                    project_id: proj.id,
                                    agent,
                                },
                            ));
                        }
                    }
                    SessionsAction::OpenArtifacts { key } => {
                        if let Some(row) = panel.last_rows.get(&key) {
                            deferred_open = Some((
                                panel.host.clone(),
                                SessionOpenRequest::OpenArtifactsPanel {
                                    project_id: row.project_id,
                                    session_key: row.session_key.clone(),
                                    session_title: row.title.clone(),
                                },
                            ));
                        }
                    }
                    SessionsAction::CopyText(text) => {
                        cx.write_to_clipboard(ClipboardItem::new_string(text));
                    }
                    SessionsAction::ClosePanel => {
                        deferred_open = Some((panel.host.clone(), SessionOpenRequest::ClosePanel));
                    }
                });

                if ok.is_err() {
                    break;
                }

                if let Some((host, op)) = deferred_mutation {
                    let _ = cx.update(|_window, app| host.mutate_session(op, app));
                    let _ = this.update(cx, |panel, cx| panel.push_snapshot(cx));
                }
                if let Some((host, req)) = deferred_open {
                    // Closing the drawer (or handing the panel to Artifacts)
                    // drops it; recomputing its rows first would be wasted.
                    let stays_open = !matches!(
                        req,
                        SessionOpenRequest::ClosePanel
                            | SessionOpenRequest::OpenArtifactsPanel { .. }
                    );
                    let _ = cx.update(|window, app| host.open_session(req, window, app));
                    if stays_open {
                        let _ = this.update(cx, |panel, cx| panel.push_snapshot(cx));
                    }
                }
            }
        });

        let installed_agents = installed_agents();
        let panel = Self {
            mount_id,
            project,
            artifacts: HashMap::new(),
            artifact_projects: HashSet::new(),
            artifact_gen: 0,
            loading_artifacts: false,
            artifacts_dirty: false,
            query: String::new(),
            filter: SessionFilter::All,
            last_rows: HashMap::new(),
            last_snapshot: None,
            installed_agents,
            host,
            app_view,
            events_tx,
            _theme_sub: theme_sub,
            _actions_task: actions_task,
        };
        // The panel is created from a `KumuApp` listener, so the app is still
        // leased: the host's session/pane queries read it and would double
        // lease it. Read them after the click returns.
        let deferred = cx.entity().downgrade();
        (**cx).defer(move |cx| {
            if let Some(panel) = deferred.upgrade() {
                panel.update(cx, |panel, cx| {
                    panel.scan_artifacts(cx);
                    panel.push_snapshot(cx);
                });
            }
        });
        Self::watch(cx);
        panel
    }

    fn set_project(&mut self, project: Option<PluginProject>, cx: &mut Context<Self>) {
        let same_identity = match (&self.project, &project) {
            (Some(current), Some(next)) => current.id == next.id && current.path == next.path,
            (None, None) => true,
            _ => false,
        };
        if same_identity {
            let metadata_changed = match (&self.project, &project) {
                (Some(current), Some(next)) => {
                    current.name != next.name || current.branch_name != next.branch_name
                }
                (None, None) => false,
                _ => false,
            };
            if !metadata_changed {
                return;
            }
            self.project = project;
            self.last_snapshot = None;
            self.push_snapshot(cx);
            cx.notify();
            return;
        }
        let artifact_scope_changed = match (&self.project, &project) {
            (Some(current), Some(next)) => current.id != next.id || current.path != next.path,
            (None, None) => false,
            _ => true,
        };
        self.project = project;
        self.last_snapshot = None;
        if artifact_scope_changed {
            self.artifact_gen += 1;
            self.artifacts.clear();
            self.scan_artifacts(cx);
        }
        self.push_snapshot(cx);
        cx.notify();
    }

    /// Live pane state changed (focus, agent status, title, unseen marker).
    /// Recompute rows, rescanning artifacts only if the worktree set changed.
    fn sync_live(&mut self, cx: &mut Context<Self>) {
        let projects = self.worktree_projects(cx);
        if artifact_scope_changed(&self.artifact_projects, &projects) {
            self.scan_artifacts(cx);
        }
        self.push_snapshot(cx);
    }
}

impl SessionsPanel {
    /// An artifact was published or removed: the per-conversation counts are
    /// stale until the directory is rescanned, which `sync_live` deliberately
    /// does not do.
    pub fn artifacts_changed(&mut self, cx: &mut Context<Self>) {
        self.scan_artifacts(cx);
        self.push_snapshot(cx);
    }

    fn watch(cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(REFRESH_INTERVAL).await;
                let keep = this.update(cx, |panel, cx| {
                    panel.scan_artifacts(cx);
                    panel.push_snapshot(cx);
                });
                if keep.is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    fn scan_artifacts(&mut self, cx: &mut Context<Self>) {
        if self.loading_artifacts {
            // A publish can land during the scan; remember it so the finished
            // scan does not leave counts one publish behind.
            self.artifacts_dirty = true;
            return;
        }
        if self.project.is_none() {
            self.artifacts.clear();
            self.artifact_projects.clear();
            return;
        }
        let projects = self.worktree_projects(cx);
        self.loading_artifacts = true;
        let generation = self.artifact_gen;
        let paths: Vec<_> = projects
            .into_iter()
            .map(|project| (project.id, project.path))
            .collect();
        self.artifact_projects = paths.iter().map(|(id, _)| *id).collect();
        let store = artifacts::store_root();
        cx.spawn(async move |this, cx| {
            let by_project = cx
                .background_executor()
                .spawn(async move { artifacts::scan_projects(&store, &paths) })
                .await;
            let _ = this.update(cx, |panel, cx| {
                panel.loading_artifacts = false;
                if panel.artifact_gen == generation {
                    panel.artifacts = by_project;
                    panel.push_snapshot(cx);
                }
                if panel.artifacts_dirty {
                    panel.artifacts_dirty = false;
                    panel.scan_artifacts(cx);
                }
            });
        })
        .detach();
    }

    fn worktree_projects(&self, cx: &App) -> Vec<PluginProject> {
        let Some(project) = self.project.clone() else {
            return Vec::new();
        };
        let mut projects = vec![project.clone()];
        projects.extend(self.host.sibling_projects(project.id, cx));
        projects
    }

    fn push_snapshot(&mut self, cx: &App) {
        let Some(project) = self.project.clone() else {
            self.last_rows.clear();
            let snapshot = SessionsSnapshot {
                project_id: None,
                loaded: true,
                filter: self.filter,
                groups: Vec::new(),
                counts: SessionCounts::default(),
                workspace_count: 0,
                total: 0,
                installed_agents: self.installed_agents.clone(),
            };
            if self.last_snapshot.as_ref() != Some(&snapshot) {
                self.last_snapshot = Some(snapshot.clone());
                let _ = self.events_tx.unbounded_send(snapshot);
            }
            return;
        };

        let current_records = self.host.project_sessions(project.id, cx);
        let current_panes = self.host.all_project_panes(project.id, cx);
        let peers = self.host.sibling_projects(project.id, cx);
        let current_artifacts = self
            .artifacts
            .get(&project.id)
            .map(Vec::as_slice)
            .unwrap_or_default();
        let mut peer_data: Vec<WorkspaceSessionData<'_>> = peers
            .into_iter()
            .map(|peer| {
                let records = self.host.project_sessions(peer.id, cx);
                let panes = self.host.all_project_panes(peer.id, cx);
                let artifacts = self
                    .artifacts
                    .get(&peer.id)
                    .map(Vec::as_slice)
                    .unwrap_or_default();
                WorkspaceSessionData {
                    project: peer,
                    records,
                    panes,
                    artifacts,
                }
            })
            .collect();
        peer_data.sort_by(|a, b| {
            a.project
                .branch_name
                .as_deref()
                .unwrap_or(&a.project.name)
                .cmp(b.project.branch_name.as_deref().unwrap_or(&b.project.name))
        });

        let current = WorkspaceSessions {
            project_id: project.id,
            project_name: &project.name,
            project_root: &project.path,
            branch_name: project.branch_name.as_deref(),
            records: &current_records,
            panes: &current_panes,
            artifacts: current_artifacts,
        };
        let siblings: Vec<WorkspaceSessions<'_>> = peer_data
            .iter()
            .map(|data| WorkspaceSessions {
                project_id: data.project.id,
                project_name: &data.project.name,
                project_root: &data.project.path,
                branch_name: data.project.branch_name.as_deref(),
                records: &data.records,
                panes: &data.panes,
                artifacts: data.artifacts,
            })
            .collect();

        let (groups, counts) =
            build_session_groups(&current, &siblings, self.filter, &self.query, Utc::now());

        self.last_rows.clear();
        for group in &groups {
            for row in &group.rows {
                self.last_rows.insert(row.key.clone(), row.clone());
            }
        }

        let snapshot = SessionsSnapshot {
            project_id: Some(project.id),
            loaded: true,
            filter: self.filter,
            groups,
            counts,
            workspace_count: peer_data.len() + 1,
            total: counts.all,
            installed_agents: self.installed_agents.clone(),
        };
        if self.last_snapshot.as_ref() != Some(&snapshot) {
            self.last_snapshot = Some(snapshot.clone());
            let _ = self.events_tx.unbounded_send(snapshot);
        }
    }
}

impl Render for SessionsPanel {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div().size_full().child(self.app_view.clone())
    }
}

fn installed_agents() -> Vec<InstalledAgentOption> {
    AGENTS
        .iter()
        .filter(|def| installed(def.id))
        .map(|def| InstalledAgentOption {
            id: def.id.to_owned(),
            name: def.name.to_owned(),
        })
        .collect()
}

fn agent_meta(agent_id: &str) -> (&'static str, Option<&'static str>) {
    AGENTS
        .iter()
        .find(|a| a.id.eq_ignore_ascii_case(agent_id))
        .map_or(("", None), |a| (a.name, a.logo))
}

/// Format a conversation's working directory relative to `project_root`.
/// Returns `None` when the conversation ran at the project root itself.
pub(crate) fn relative_subdir(cwd: &str, project_root: &Path) -> Option<String> {
    let trimmed = cwd.trim();
    if trimmed.is_empty() {
        return None;
    }
    let cwd_path = Path::new(trimmed);
    if cwd_path == project_root {
        return None;
    }
    if let Ok(rel) = cwd_path.strip_prefix(project_root) {
        let rel_str = rel.to_string_lossy();
        if rel_str.is_empty() {
            return None;
        }
        return Some(format!("./{rel_str}"));
    }
    Some(shorten_home(trimmed))
}

fn shorten_home(path: &str) -> String {
    if let Ok(home) = std::env::var("HOME") {
        let home = home.trim_end_matches('/');
        if !home.is_empty() {
            if path == home {
                return "~".to_string();
            }
            if let Some(rest) = path.strip_prefix(home).and_then(|s| s.strip_prefix('/')) {
                return format!("~/{rest}");
            }
        }
    }
    path.to_string()
}

fn format_resume_command(agent: &str, session_id: &str) -> String {
    let args = launch_args(agent, Some(session_id), &[]);
    if args.is_empty() {
        return String::new();
    }
    format!("{agent} {}", args.join(" "))
}

fn parse_sqlite_utc(ts: &str) -> Option<DateTime<Utc>> {
    NaiveDateTime::parse_from_str(ts.trim(), "%Y-%m-%d %H:%M:%S")
        .ok()
        .map(|naive| Utc.from_utc_datetime(&naive))
}

fn format_relative_time(ts: &str, now: DateTime<Utc>) -> (String, bool) {
    let Some(dt) = parse_sqlite_utc(ts) else {
        return (String::new(), false);
    };
    let local_dt = dt.with_timezone(&Local);
    let local_now = now.with_timezone(&Local);
    let is_today = local_dt.date_naive() == local_now.date_naive();

    let secs = now.signed_duration_since(dt).num_seconds().max(0);
    let label = if secs < 60 {
        "刚刚".to_string()
    } else if secs < 3600 {
        format!("{} 分钟前", secs / 60)
    } else if secs < 86_400 && is_today {
        format!("{} 小时前", secs / 3600)
    } else if (local_now.date_naive() - local_dt.date_naive()).num_days() == 1 {
        "昨天".to_string()
    } else {
        local_dt.format("%m-%d").to_string()
    };
    (label, is_today)
}

fn build_handoff_prompt(row: &SessionRow) -> String {
    if row.artifact_paths.is_empty() {
        format!("基于前序会话「{}」，请继续推进：", row.title)
    } else {
        let paths: Vec<String> = row
            .artifact_paths
            .iter()
            .take(3)
            .map(|p| p.to_string_lossy().into_owned())
            .collect();
        format!(
            "基于前序会话「{}」（参考相关产物：{}），请继续推进：",
            row.title,
            paths.join("、")
        )
    }
}

/// One worktree's durable rows and live panes.
pub(super) struct WorkspaceSessions<'a> {
    pub(super) project_id: i64,
    pub(super) project_name: &'a str,
    pub(super) project_root: &'a Path,
    pub(super) branch_name: Option<&'a str>,
    pub(super) records: &'a [AgentSessionRecord],
    pub(super) panes: &'a [PaneTarget],
    pub(super) artifacts: &'a [Artifact],
}

struct WorkspaceSessionData<'a> {
    project: PluginProject,
    records: Vec<AgentSessionRecord>,
    panes: Vec<PaneTarget>,
    artifacts: &'a [Artifact],
}

fn artifact_scope_changed(previous: &HashSet<i64>, projects: &[PluginProject]) -> bool {
    previous.len() != projects.len()
        || projects
            .iter()
            .any(|project| !previous.contains(&project.id))
}

/// Merge durable `agent_sessions` records with live project panes and published
/// artifacts into ordered UI groups. Pure for deterministic unit testing.
pub(super) fn build_session_groups(
    current: &WorkspaceSessions<'_>,
    siblings: &[WorkspaceSessions<'_>],
    filter: SessionFilter,
    query: &str,
    now: DateTime<Utc>,
) -> (Vec<SessionGroup>, SessionCounts) {
    let mut counts = SessionCounts::default();
    let q = query.trim().to_lowercase();
    let mut groups = Vec::new();
    let workspaces = std::iter::once(current).chain(siblings.iter());
    for workspace in workspaces {
        let mut pinned = Vec::new();
        let mut open = Vec::new();
        let mut today = Vec::new();
        let mut earlier = Vec::new();

        for (row, is_today) in rows_for_workspace(workspace, now) {
            if !matches_query(&row, &q) {
                continue;
            }
            if row.pinned {
                counts.pinned += 1;
            }
            if row.artifact_count > 0 {
                counts.with_artifacts += 1;
            }
            counts.all += 1;
            if !matches_filter(&row, filter) {
                continue;
            }
            if row.pinned {
                pinned.push(row);
            } else if row.online {
                open.push(row);
            } else if is_today {
                today.push(row);
            } else {
                earlier.push(row);
            }
        }

        pinned.sort_by_key(|row| {
            (
                std::cmp::Reverse(row.online),
                std::cmp::Reverse(row.activity),
            )
        });
        open.sort_by_key(row_urgency);
        today.sort_by_key(|row| std::cmp::Reverse(row.activity));
        earlier.sort_by_key(|row| std::cmp::Reverse(row.activity));
        let mut rows = Vec::new();
        rows.extend(pinned);
        rows.extend(open);
        rows.extend(today);
        rows.extend(earlier);
        let is_current = workspace.project_id == current.project_id;
        let include_empty_current = is_current && filter == SessionFilter::All && q.is_empty();
        if rows.is_empty() && !include_empty_current {
            continue;
        }
        let branch_name = workspace
            .branch_name
            .filter(|branch| !branch.trim().is_empty());
        push_group(
            &mut groups,
            &format!("worktree:{}", workspace.project_id),
            branch_name.unwrap_or(workspace.project_name),
            is_current,
            is_current,
            branch_name.is_some(),
            rows,
        );
    }

    (groups, counts)
}

fn push_group(
    groups: &mut Vec<SessionGroup>,
    key: &str,
    title: &str,
    default_expanded: bool,
    is_current: bool,
    has_branch: bool,
    rows: Vec<SessionRow>,
) {
    groups.push(SessionGroup {
        key: key.to_string(),
        title: title.to_string(),
        default_expanded,
        is_current,
        has_branch,
        rows,
    });
}

fn matches_filter(row: &SessionRow, filter: SessionFilter) -> bool {
    match filter {
        SessionFilter::All => true,
        SessionFilter::Pinned => row.pinned,
        SessionFilter::WithArtifacts => row.artifact_count > 0,
    }
}

fn matches_query(row: &SessionRow, query: &str) -> bool {
    query.is_empty()
        || row.title.to_lowercase().contains(query)
        || row.agent_name.to_lowercase().contains(query)
        || row.agent.to_lowercase().contains(query)
        || row.session_id.to_lowercase().contains(query)
        || row.workspace_name.to_lowercase().contains(query)
        || row
            .branch_name
            .as_deref()
            .is_some_and(|branch| branch.to_lowercase().contains(query))
        || row
            .subdir
            .as_deref()
            .is_some_and(|subdir| subdir.to_lowercase().contains(query))
}

/// Waiting agents need attention first, then failures, running turns, finished
/// turns, and finally idle ones.
fn row_urgency(row: &SessionRow) -> (u8, bool, std::cmp::Reverse<i64>) {
    let rank = match row.state {
        Some(AgentState::Waiting) => 0,
        Some(AgentState::Failed) => 1,
        Some(AgentState::Running) => 2,
        Some(AgentState::Completed) => 3,
        None => 4,
    };
    (rank, !row.unseen, std::cmp::Reverse(row.activity))
}

fn rows_for_workspace(
    workspace: &WorkspaceSessions<'_>,
    now: DateTime<Utc>,
) -> Vec<(SessionRow, bool)> {
    // Artifacts are stored per `(agent, session)`; a session id alone is not
    // an identity any more.
    let mut artifacts_by_session: HashMap<(&str, &str), Vec<PathBuf>> = HashMap::new();
    for artifact in workspace.artifacts {
        let (agent, session) = (
            artifact.meta.agent.as_str(),
            artifact.meta.session_id.as_str(),
        );
        if agent.is_empty() || session.is_empty() {
            continue;
        }
        artifacts_by_session
            .entry((agent, session))
            .or_default()
            .push(artifact.entry_path());
    }

    // Map `(agent, session_id)` -> live PaneTarget (preferring the focused one).
    let mut live_by_session: HashMap<(&str, &str), &PaneTarget> = HashMap::new();
    for pane in workspace.panes {
        if let (Some(agent), Some(sid)) = (pane.agent.as_deref(), pane.agent_session_id.as_deref())
        {
            let entry = live_by_session.entry((agent, sid)).or_insert(pane);
            if pane.focused {
                *entry = pane;
            }
        }
    }

    let mut all_rows: Vec<(SessionRow, bool)> = Vec::new();
    let mut covered_panes: std::collections::HashSet<u64> = std::collections::HashSet::new();

    for rec in workspace.records {
        let live_pane = live_by_session
            .get(&(rec.agent.as_str(), rec.agent_session_id.as_str()))
            .copied();
        if let Some(lp) = live_pane {
            covered_panes.insert(lp.pane);
        }

        let (meta_name, logo) = agent_meta(&rec.agent);
        let agent_name = if meta_name.is_empty() {
            rec.agent.clone()
        } else {
            meta_name.to_string()
        };

        let title = if rec.title_manual && !rec.title.trim().is_empty() {
            rec.title.clone()
        } else if let Some(lp) = live_pane
            && !lp.title.trim().is_empty()
            && lp.title != agent_name
        {
            lp.title.clone()
        } else if !rec.title.trim().is_empty() {
            rec.title.clone()
        } else {
            format!("{agent_name} 会话")
        };

        let artifact_paths = artifacts_by_session
            .get(&(rec.agent.as_str(), rec.agent_session_id.as_str()))
            .cloned()
            .unwrap_or_default();
        let (time_label, is_today) = format_relative_time(&rec.last_active_at, now);
        let activity = parse_sqlite_utc(&rec.last_active_at)
            .map(|at| at.timestamp())
            .unwrap_or(0);

        let row = SessionRow {
            key: format!(
                "{}:{}:{}",
                workspace.project_id, rec.agent, rec.agent_session_id
            ),
            project_id: workspace.project_id,
            agent: rec.agent.clone(),
            agent_name,
            agent_logo: logo,
            session_id: rec.agent_session_id.clone(),
            // The artifacts drawer groups by this key. It comes from the
            // artifacts module so a change there (e.g. binding a session to
            // its agent as well) is a compile error here, not a silent
            // "no artifacts" filter.
            session_key: crate::artifacts::session_key(&rec.agent, &rec.agent_session_id),
            cwd: rec.cwd.clone(),
            workspace_name: workspace.project_name.to_string(),
            subdir: relative_subdir(&rec.cwd, workspace.project_root),
            title,
            pinned: rec.pinned,
            online: live_pane.is_some(),
            focused: live_pane.is_some_and(|lp| lp.focused),
            unseen: live_pane.is_some_and(|lp| lp.unseen),
            pane: live_pane.map(|lp| lp.pane),
            tab_name: live_pane.map(|lp| lp.tab_name.clone()),
            state: live_pane.and_then(|lp| lp.state),
            artifact_count: artifact_paths.len(),
            artifact_paths,
            activity,
            time_label,
            resume_cmd: format_resume_command(&rec.agent, &rec.agent_session_id),
            branch_name: workspace.branch_name.map(str::to_owned),
        };
        all_rows.push((row, is_today));
    }

    // Also include live agent panes that have not reported a resumable session id yet.
    for pane in workspace.panes {
        let Some(agent_id) = pane.agent.as_deref() else {
            continue;
        };
        if covered_panes.contains(&pane.pane) {
            continue;
        }
        let (meta_name, logo) = agent_meta(agent_id);
        let agent_name = if meta_name.is_empty() {
            agent_id.to_string()
        } else {
            meta_name.to_string()
        };
        let row = SessionRow {
            key: format!("live-pane:{}:{}", workspace.project_id, pane.pane),
            project_id: workspace.project_id,
            agent: agent_id.to_string(),
            agent_name,
            agent_logo: logo,
            session_id: String::new(),
            session_key: String::new(),
            cwd: workspace.project_root.to_string_lossy().into_owned(),
            workspace_name: workspace.project_name.to_string(),
            subdir: None,
            title: pane.title.clone(),
            pinned: false,
            online: true,
            focused: pane.focused,
            unseen: pane.unseen,
            pane: Some(pane.pane),
            tab_name: Some(pane.tab_name.clone()),
            state: pane.state,
            artifact_count: 0,
            artifact_paths: Vec::new(),
            activity: 0,
            time_label: String::new(),
            resume_cmd: String::new(),
            branch_name: workspace.branch_name.map(str::to_owned),
        };
        all_rows.push((row, true));
    }

    all_rows
}

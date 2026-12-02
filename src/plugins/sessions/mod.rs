//! Sessions drawer: per-project index of live and resumable agent conversations.
//!
//! Combines durable rows from SQLite (`agent_sessions`) with live pane state
//! from `PluginHost` and published artifact counts from the user-level store.

mod view;

#[cfg(test)]
mod tests;

use std::collections::HashMap;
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

const REFRESH_INTERVAL: Duration = Duration::from_secs(2);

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

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct SessionRow {
    /// Unique UI identity (`"<agent>:<session_id>"` or `"live-pane:<pane>"`).
    pub(super) key: String,
    pub(super) project_id: i64,
    pub(super) agent: String,
    pub(super) agent_name: String,
    pub(super) agent_logo: Option<&'static str>,
    /// Empty only for transient live panes that have not reported a session id yet.
    pub(super) session_id: String,
    pub(super) cwd: String,
    pub(super) subdir: Option<String>,
    pub(super) title: String,
    pub(super) pinned: bool,
    pub(super) online: bool,
    pub(super) focused: bool,
    pub(super) pane: Option<u64>,
    pub(super) tab_name: Option<String>,
    pub(super) state: Option<AgentState>,
    pub(super) artifact_count: usize,
    pub(super) artifact_paths: Vec<PathBuf>,
    pub(super) time_label: String,
    pub(super) resume_cmd: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct SessionGroup {
    pub(super) title: &'static str,
    pub(super) rows: Vec<SessionRow>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct SessionsSnapshot {
    pub(super) project_id: Option<i64>,
    pub(super) loaded: bool,
    pub(super) filter: SessionFilter,
    pub(super) groups: Vec<SessionGroup>,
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
    OpenArtifacts,
    CopyText(String),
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
    artifacts: Vec<Artifact>,
    artifact_gen: u64,
    loading_artifacts: bool,
    query: String,
    filter: SessionFilter,
    last_rows: HashMap<String, SessionRow>,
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
                            && !row.session_id.is_empty()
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
                            deferred_open = Some((
                                panel.host.clone(),
                                SessionOpenRequest::Handoff {
                                    project_id: row.project_id,
                                    target_agent,
                                    cwd: row.cwd.clone(),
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
                    SessionsAction::OpenArtifacts => {
                        deferred_open =
                            Some((panel.host.clone(), SessionOpenRequest::OpenArtifactsPanel));
                    }
                    SessionsAction::CopyText(text) => {
                        cx.write_to_clipboard(ClipboardItem::new_string(text));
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
                    let _ = cx.update(|window, app| host.open_session(req, window, app));
                    let _ = this.update(cx, |panel, cx| panel.push_snapshot(cx));
                }
            }
        });

        let mut panel = Self {
            mount_id,
            project,
            artifacts: Vec::new(),
            artifact_gen: 0,
            loading_artifacts: false,
            query: String::new(),
            filter: SessionFilter::All,
            last_rows: HashMap::new(),
            host,
            app_view,
            events_tx,
            _theme_sub: theme_sub,
            _actions_task: actions_task,
        };
        panel.scan_artifacts(cx);
        // The panel is created from a `KumuApp` listener, so the app is still
        // leased: the host's session/pane queries read it and would double
        // lease it. Read them after the click returns.
        let deferred = cx.entity().downgrade();
        (**cx).defer(move |cx| {
            if let Some(panel) = deferred.upgrade() {
                panel.update(cx, |panel, cx| panel.push_snapshot(cx));
            }
        });
        Self::watch(cx);
        panel
    }

    fn set_project(&mut self, project: Option<PluginProject>, cx: &mut Context<Self>) {
        if self.project == project {
            self.push_snapshot(cx);
            return;
        }
        self.project = project;
        self.artifact_gen += 1;
        self.artifacts.clear();
        self.scan_artifacts(cx);
        self.push_snapshot(cx);
        cx.notify();
    }
}

impl SessionsPanel {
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
            return;
        }
        let Some(project) = self.project.clone() else {
            self.artifacts.clear();
            return;
        };
        self.loading_artifacts = true;
        let generation = self.artifact_gen;
        let path = project.path;
        let store = artifacts::store_root();
        cx.spawn(async move |this, cx| {
            let list = cx
                .background_executor()
                .spawn(async move { artifacts::scan(&store, &path) })
                .await;
            let _ = this.update(cx, |panel, cx| {
                panel.loading_artifacts = false;
                if panel.artifact_gen == generation {
                    panel.artifacts = list;
                    panel.push_snapshot(cx);
                }
            });
        })
        .detach();
    }

    fn push_snapshot(&mut self, cx: &App) {
        let installed_agents: Vec<InstalledAgentOption> = AGENTS
            .iter()
            .filter(|def| installed(def.id))
            .map(|def| InstalledAgentOption {
                id: def.id.to_owned(),
                name: def.name.to_owned(),
            })
            .collect();

        let Some(project) = &self.project else {
            self.last_rows.clear();
            let _ = self.events_tx.unbounded_send(SessionsSnapshot {
                project_id: None,
                loaded: true,
                filter: self.filter,
                groups: Vec::new(),
                total: 0,
                installed_agents,
            });
            return;
        };

        let records = self.host.project_sessions(project.id, cx);
        let panes = self.host.all_project_panes(project.id, cx);
        let (groups, total) = build_session_groups(
            project.id,
            &project.path,
            &records,
            &panes,
            &self.artifacts,
            self.filter,
            &self.query,
            Utc::now(),
        );

        self.last_rows.clear();
        for group in &groups {
            for row in &group.rows {
                self.last_rows.insert(row.key.clone(), row.clone());
            }
        }

        let _ = self.events_tx.unbounded_send(SessionsSnapshot {
            project_id: Some(project.id),
            loaded: true,
            filter: self.filter,
            groups,
            total,
            installed_agents,
        });
    }
}

impl Render for SessionsPanel {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div().size_full().child(self.app_view.clone())
    }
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

/// Merge durable `agent_sessions` records with live project panes and published
/// artifacts into ordered UI groups. Pure for deterministic unit testing.
#[allow(clippy::too_many_arguments)]
pub(super) fn build_session_groups(
    project_id: i64,
    project_root: &Path,
    records: &[AgentSessionRecord],
    panes: &[PaneTarget],
    artifacts: &[Artifact],
    filter: SessionFilter,
    query: &str,
    now: DateTime<Utc>,
) -> (Vec<SessionGroup>, usize) {
    let mut artifacts_by_session: HashMap<(&str, &str), Vec<PathBuf>> = HashMap::new();
    for artifact in artifacts {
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
    for pane in panes {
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

    for rec in records {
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
        let (time_label, is_today) = if live_pane.is_some() {
            ("在线".to_string(), true)
        } else {
            format_relative_time(&rec.last_active_at, now)
        };

        let row = SessionRow {
            key: format!("{}:{}", rec.agent, rec.agent_session_id),
            project_id,
            agent: rec.agent.clone(),
            agent_name,
            agent_logo: logo,
            session_id: rec.agent_session_id.clone(),
            cwd: rec.cwd.clone(),
            subdir: relative_subdir(&rec.cwd, project_root),
            title,
            pinned: rec.pinned,
            online: live_pane.is_some(),
            focused: live_pane.is_some_and(|lp| lp.focused),
            pane: live_pane.map(|lp| lp.pane),
            tab_name: live_pane.map(|lp| lp.tab_name.clone()),
            state: live_pane.and_then(|lp| lp.state),
            artifact_count: artifact_paths.len(),
            artifact_paths,
            time_label,
            resume_cmd: format_resume_command(&rec.agent, &rec.agent_session_id),
        };
        all_rows.push((row, is_today));
    }

    // Also include live agent panes that have not reported a resumable session id yet.
    for pane in panes {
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
            key: format!("live-pane:{}", pane.pane),
            project_id,
            agent: agent_id.to_string(),
            agent_name,
            agent_logo: logo,
            session_id: String::new(),
            cwd: project_root.to_string_lossy().into_owned(),
            subdir: None,
            title: pane.title.clone(),
            pinned: false,
            online: true,
            focused: pane.focused,
            pane: Some(pane.pane),
            tab_name: Some(pane.tab_name.clone()),
            state: pane.state,
            artifact_count: 0,
            artifact_paths: Vec::new(),
            time_label: "在线".to_string(),
            resume_cmd: String::new(),
        };
        all_rows.push((row, true));
    }

    let total = all_rows.len();
    let q = query.trim().to_lowercase();

    let mut pinned = Vec::new();
    let mut open = Vec::new();
    let mut today = Vec::new();
    let mut earlier = Vec::new();

    for (row, is_today) in all_rows {
        if filter == SessionFilter::Pinned && !row.pinned {
            continue;
        }
        if filter == SessionFilter::WithArtifacts && row.artifact_count == 0 {
            continue;
        }
        if !q.is_empty() {
            let matches = row.title.to_lowercase().contains(&q)
                || row.agent_name.to_lowercase().contains(&q)
                || row.agent.to_lowercase().contains(&q)
                || row.session_id.to_lowercase().contains(&q)
                || row
                    .subdir
                    .as_deref()
                    .is_some_and(|s| s.to_lowercase().contains(&q));
            if !matches {
                continue;
            }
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

    let mut groups = Vec::new();
    if !pinned.is_empty() {
        groups.push(SessionGroup {
            title: "已置顶",
            rows: pinned,
        });
    }
    if !open.is_empty() {
        groups.push(SessionGroup {
            title: "当前打开",
            rows: open,
        });
    }
    if !today.is_empty() {
        groups.push(SessionGroup {
            title: "今天",
            rows: today,
        });
    }
    if !earlier.is_empty() {
        groups.push(SessionGroup {
            title: "更早",
            rows: earlier,
        });
    }

    (groups, total)
}

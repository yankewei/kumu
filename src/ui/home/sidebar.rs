//! Left column host adapter: builds [`SidebarSnapshot`] for the Pure Rust NSH
//! sidebar (`sidebar_nsh.rs`) and handles [`SidebarAction`] callbacks.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use gpui::{App, ClipboardItem, Context, Window};

use super::KumuApp;
use super::sidebar_nsh::{
    AgentRowSnapshot, ProjectRowKind, ProjectRowSnapshot, SidebarAction, SidebarSnapshot,
    UpdateNoticeSnapshot,
};
use crate::agent::AgentState;
use crate::app::ProjectDirSync;
use crate::app::layout::{PaneId, ProjectTabs};
use crate::db::Project;
use crate::updates::UpdateStatus;

impl KumuApp {
    /// Periodically probe each checkout's current git branch off the UI thread
    /// while the sessions drawer is open so branch switches stay current.
    pub(super) fn start_project_branch_watcher(&self, cx: &mut Context<Self>) {
        self.refresh_project_branches(cx);
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(std::time::Duration::from_secs(3))
                    .await;
                let Ok((projects, show)) = this.update(cx, |app, cx| {
                    (app.project_branch_paths(cx), app.branch_rows_visible())
                }) else {
                    break;
                };
                if !show || projects.is_empty() {
                    continue;
                }
                let branches = cx
                    .background_executor()
                    .spawn(async move { probe_project_branches(projects) })
                    .await;
                if this
                    .update(cx, |app, cx| app.apply_project_branches(branches, cx))
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
    }

    /// Trigger an immediate background probe of checkout branches (used by the
    /// sessions drawer).
    pub(super) fn refresh_project_branches(&self, cx: &mut Context<Self>) {
        let projects = self.project_branch_paths(cx);
        if projects.is_empty() {
            return;
        }
        cx.spawn(async move |this, cx| {
            let branches = cx
                .background_executor()
                .spawn(async move { probe_project_branches(projects) })
                .await;
            let _ = this.update(cx, |app, cx| app.apply_project_branches(branches, cx));
        })
        .detach();
    }

    /// Bind freshly opened `+` terminals to the directory the user `cd`s into.
    ///
    /// Only unbound projects are watched, and only until their first bind.
    /// Once bound, changing directories never renames or merges the project.
    pub(super) fn start_terminal_directory_watcher(&self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(600))
                    .await;
                let Ok(entries) = this.update(cx, |app, cx| {
                    if app.unbound_projects.is_empty() {
                        return Vec::new();
                    }
                    app.unbound_terminal_directories(cx)
                }) else {
                    break;
                };
                if entries.is_empty() {
                    continue;
                }
                let Ok(()) = this.update(cx, |app, cx| {
                    for (project_id, pane, dir) in entries {
                        app.bind_unbound_project_dir(project_id, pane, &dir, cx);
                    }
                }) else {
                    break;
                };
            }
        })
        .detach();
    }

    /// `(project_id, pane_id, cwd)` entries for unbound projects. Every pane is
    /// reported with the focused pane first, so a split or multi-tab temporary
    /// project still binds when any terminal moves out of the default folder.
    fn unbound_terminal_directories(&mut self, cx: &Context<Self>) -> Vec<(i64, PaneId, String)> {
        let workspace = self.workspace.read(cx);
        let mut entries = Vec::new();
        let mut stop = Vec::new();
        for &project_id in &self.unbound_projects {
            if workspace.project(project_id).is_none() {
                stop.push(project_id);
                continue;
            }
            let Some(tabs) = self.tabs_by_project.get(&project_id) else {
                stop.push(project_id);
                continue;
            };
            let panes = tabs.panes();
            if panes.is_empty() {
                stop.push(project_id);
                continue;
            }
            for pane in panes {
                if let Some(cwd) = workspace.pane_cwd(pane.0) {
                    entries.push((project_id, pane, cwd));
                }
            }
        }
        for id in stop {
            self.unbound_projects.remove(&id);
        }
        entries.sort_by_key(|(_, pane, _)| usize::from(*pane != self.focused));
        entries
    }

    fn bind_unbound_project_dir(
        &mut self,
        project_id: i64,
        pane: PaneId,
        cwd: &str,
        cx: &mut Context<Self>,
    ) {
        if !self.unbound_projects.contains(&project_id) {
            return;
        }
        // Re-check right before mutating in case the pane or its tab closed
        // since the snapshot was collected.
        let belongs = self
            .pane_tab(pane)
            .is_some_and(|(project, _)| project == project_id);
        if !belongs {
            return;
        }
        let outcome = self.workspace.update(cx, |workspace, cx| {
            workspace.bind_project_directory(project_id, cwd, cx)
        });
        let Some(outcome) = outcome else {
            return;
        };
        self.unbound_projects.remove(&project_id);
        match outcome {
            ProjectDirSync::Updated { id, path_changed } => {
                if path_changed {
                    self.expand_repository_group(id, cx);
                    self.history_scanned_at.remove(&id);
                    self.artifact_unread.remove(&id);
                    self.project_branches.remove(&id);
                }
                if self.selected == Some(id) {
                    self.sync_plugin_project(cx);
                }
                self.refresh_project_branches(cx);
                self.persist_workspace(cx);
                cx.notify();
            }
            ProjectDirSync::Migrate {
                target_id,
                removed_source,
            } => {
                self.migrate_project_tabs(project_id, target_id, pane, removed_source, cx);
            }
        }
    }

    /// Move every tab of an unbound project into `target_id` without killing
    /// or restarting its PTYs, selecting the tab that holds `pane`.
    fn migrate_project_tabs(
        &mut self,
        source_id: i64,
        target_id: i64,
        pane: PaneId,
        removed_source: bool,
        cx: &mut Context<Self>,
    ) {
        if source_id == target_id {
            return;
        }
        self.unbound_projects.remove(&source_id);
        let Some(source_tabs) = self.tabs_by_project.remove(&source_id) else {
            return;
        };
        self.expand_repository_group(target_id, cx);
        let was_selected = self.selected == Some(source_id);
        let target_was_empty = !self.tabs_by_project.contains_key(&target_id);
        let target_was_selected = self.selected == Some(target_id);
        let mut target_tabs = self
            .tabs_by_project
            .remove(&target_id)
            .unwrap_or(ProjectTabs {
                tabs: Vec::new(),
                selected: 0,
            });
        let base_index = target_tabs.tabs.len();
        let mut pane_tab_index = None;
        for (offset, tab) in source_tabs.tabs.into_iter().enumerate() {
            let panes = tab.layout.panes();
            if panes.contains(&pane) {
                pane_tab_index = Some(base_index + offset);
            }
            for moved in panes {
                self.workspace.update(cx, |workspace, _| {
                    workspace.reattach_pane_project(moved.0, target_id)
                });
                if let Some(view) = self.panes.get(&moved).cloned() {
                    view.update(cx, |view, _| view.set_project_id(target_id));
                }
            }
            target_tabs.tabs.push(tab);
        }
        if !target_tabs.tabs.is_empty() {
            let focus_tab = pane_tab_index
                .unwrap_or(base_index)
                .min(target_tabs.tabs.len() - 1);
            if was_selected || (target_was_selected && target_was_empty) {
                target_tabs.selected = focus_tab;
            } else if target_tabs.selected >= target_tabs.tabs.len() {
                target_tabs.selected = target_tabs.tabs.len() - 1;
            }
            self.tabs_by_project.insert(target_id, target_tabs);
        }

        if was_selected {
            self.selected = Some(target_id);
            self.focused = pane;
            self.pending_focus = Some(pane);
        } else if target_was_selected && target_was_empty {
            self.focused = pane;
            self.pending_focus = Some(pane);
        }

        // Ensure the newly selected tab (including a parked pane landing in an
        // already-selected empty project) is attached and shown.
        if was_selected || (target_was_selected && target_was_empty) {
            self.show_selected_tab(target_id, cx);
        }

        for project in self.unread_notifications.values_mut() {
            if *project == source_id {
                *project = target_id;
            }
        }
        if let Some((pending_project, _)) = self.pending_close_tab.as_mut()
            && *pending_project == source_id
        {
            *pending_project = target_id;
        }
        if removed_source {
            self.project_branches.remove(&source_id);
            self.artifact_unread.remove(&source_id);
            self.history_scanned_at.remove(&source_id);
        }

        self.sync_pane_chrome(cx);
        self.sync_plugin_project(cx);
        self.refresh_project_branches(cx);
        self.persist_workspace(cx);
        cx.notify();
    }

    /// Whether branch labels can be seen right now (sidebar rows or the
    /// sessions drawer), so the periodic probe has a consumer.
    fn branch_rows_visible(&self) -> bool {
        self.window_active
            && (self.sidebar_visible || self.open_plugin == Some(crate::plugins::sessions::ID))
    }

    fn project_branch_paths(&self, cx: &Context<Self>) -> Vec<(i64, PathBuf)> {
        if !self.branch_rows_visible() {
            return Vec::new();
        }
        let workspace = self.workspace.read(cx);
        workspace
            .projects()
            .iter()
            .map(|project| (project.id, PathBuf::from(&project.path)))
            .collect()
    }

    fn apply_project_branches(
        &mut self,
        probed: HashMap<i64, Option<String>>,
        cx: &mut Context<Self>,
    ) {
        // A failed probe keeps the last known branch instead of making the
        // label flicker away; projects no longer in the list are dropped.
        let mut branches = HashMap::with_capacity(probed.len());
        for (id, branch) in probed {
            if let Some(branch) = branch {
                branches.insert(id, branch);
            } else if let Some(previous) = self.project_branches.get(&id) {
                branches.insert(id, previous.clone());
            }
        }
        if self.project_branches != branches {
            self.project_branches = branches;
            cx.notify();
            if self.open_plugin == Some(crate::plugins::sessions::ID) {
                self.sync_plugin_project(cx);
                self.sync_open_plugin_live(cx);
            }
        }
    }

    pub(super) fn build_sidebar_snapshot(&self, cx: &Context<Self>) -> SidebarSnapshot {
        let updater = self.updater.read(cx);
        let update_notice = match updater.status() {
            UpdateStatus::Available(version) => Some(UpdateNoticeSnapshot {
                icon: "icons/arrow-up.svg",
                label: format!("新版本 {version}"),
            }),
            UpdateStatus::Downloading { downloaded, total } => {
                let label = match total {
                    Some(total) if *total > 0 => format!(
                        "正在下载 {}%",
                        (downloaded.saturating_mul(100) / total).min(100)
                    ),
                    _ => "正在下载更新…".to_string(),
                };
                Some(UpdateNoticeSnapshot {
                    icon: "icons/loader-circle.svg",
                    label,
                })
            }
            UpdateStatus::Installing => Some(UpdateNoticeSnapshot {
                icon: "icons/loader-circle.svg",
                label: "正在安装更新…".to_string(),
            }),
            UpdateStatus::Staged(_) => Some(UpdateNoticeSnapshot {
                icon: "icons/check.svg",
                label: "重启以完成更新".to_string(),
            }),
            UpdateStatus::Errored(_) if updater.available().is_some() => {
                Some(UpdateNoticeSnapshot {
                    icon: "icons/triangle-alert.svg",
                    label: "更新失败，查看详情".to_string(),
                })
            }
            _ => None,
        };

        let workspace = self.workspace.read(cx);
        let projects = workspace.projects();

        // Every project stays in the sidebar; one without live terminals is
        // dormant and wakes when selected. Worktrees always nest below their
        // repository row, which itself stays present even when dormant.
        let own_terminals: HashSet<i64> = projects
            .iter()
            .filter(|project| {
                self.tabs_by_project
                    .get(&project.id)
                    .is_some_and(|tabs| !tabs.panes().is_empty())
            })
            .map(|project| project.id)
            .collect();
        let grouped = sidebar_project_tree(projects);

        // A status change the user has not looked at yet keeps its project
        // marked, so a change in a background project is not silent. Waiting
        // and failed agents are counted per project for the row badges.
        let mut unseen_projects: HashSet<i64> = HashSet::new();
        let mut waiting_by_project: HashMap<i64, usize> = HashMap::new();
        let mut failed_by_project: HashMap<i64, usize> = HashMap::new();
        for (&project_id, tabs) in &self.tabs_by_project {
            for pane in tabs.panes() {
                let Some(entry) = self.agent_status.get(&pane) else {
                    continue;
                };
                if entry.unseen {
                    unseen_projects.insert(project_id);
                }
                match entry.state {
                    Some(AgentState::Waiting) => {
                        *waiting_by_project.entry(project_id).or_default() += 1;
                    }
                    Some(AgentState::Failed) => {
                        *failed_by_project.entry(project_id).or_default() += 1;
                    }
                    _ => {}
                }
            }
        }

        let is_unread = |project_id: i64| {
            self.unread_notifications
                .values()
                .any(|&pid| pid == project_id)
                || unseen_projects.contains(&project_id)
        };

        let mut ordered_projects: Vec<&Project> = Vec::with_capacity(projects.len());
        let mut project_rows: Vec<ProjectRowSnapshot> = Vec::with_capacity(projects.len());
        for (project, children) in grouped {
            let collapsed = !children.is_empty() && self.collapsed_groups.contains(&project.id);
            let hidden_child_unread = collapsed && children.iter().any(|wt| is_unread(wt.id));
            let child_count = |counts: &HashMap<i64, usize>, id: i64| {
                if collapsed {
                    counts.get(&id).copied().unwrap_or(0)
                } else {
                    0
                }
            };
            let waiting_agents = waiting_by_project.get(&project.id).copied().unwrap_or(0)
                + children
                    .iter()
                    .map(|wt| child_count(&waiting_by_project, wt.id))
                    .sum::<usize>();
            let failed_agents = failed_by_project.get(&project.id).copied().unwrap_or(0)
                + children
                    .iter()
                    .map(|wt| child_count(&failed_by_project, wt.id))
                    .sum::<usize>();
            ordered_projects.push(project);
            let has_active_child = children.iter().any(|wt| self.selected == Some(wt.id));
            let is_worktree = workspace.is_project_worktree(project.id);
            project_rows.push(ProjectRowSnapshot {
                id: project.id,
                name: project.name.clone(),
                path: project.path.clone(),
                kind: ProjectRowKind::Project,
                is_worktree,
                repo_name: None,
                parent_id: None,
                active: self.selected == Some(project.id),
                has_active_child,
                has_children: !children.is_empty(),
                collapsed,
                hidden: false,
                dormant: !own_terminals.contains(&project.id),
                missing: !Path::new(&project.path).is_dir(),
                git_tail: project_git_tail(
                    is_worktree,
                    &project.name,
                    self.project_branches.get(&project.id).map(String::as_str),
                ),
                waiting_agents,
                failed_agents,
                unread: is_unread(project.id) || hidden_child_unread,
            });

            for worktree in children {
                ordered_projects.push(worktree);
                project_rows.push(ProjectRowSnapshot {
                    id: worktree.id,
                    name: worktree.name.clone(),
                    path: worktree.path.clone(),
                    kind: ProjectRowKind::Worktree,
                    is_worktree: true,
                    repo_name: Some(project.name.clone()),
                    parent_id: Some(project.id),
                    active: self.selected == Some(worktree.id),
                    has_active_child: false,
                    has_children: false,
                    collapsed: false,
                    hidden: collapsed,
                    dormant: !own_terminals.contains(&worktree.id),
                    missing: !Path::new(&worktree.path).is_dir(),
                    git_tail: project_git_tail(
                        true,
                        &worktree.name,
                        self.project_branches.get(&worktree.id).map(String::as_str),
                    ),
                    waiting_agents: waiting_by_project.get(&worktree.id).copied().unwrap_or(0),
                    failed_agents: failed_by_project.get(&worktree.id).copied().unwrap_or(0),
                    unread: is_unread(worktree.id),
                });
            }
        }

        let mut agent_rows = Vec::new();
        for project in &ordered_projects {
            let Some(tabs) = self.tabs_by_project.get(&project.id) else {
                continue;
            };
            for (tab_index, tab) in tabs.tabs.iter().enumerate() {
                let tab_name = Self::tab_name(tabs, tab_index);
                for pane in tab.layout.panes() {
                    let Some(entry) = self.agent_status.get(&pane) else {
                        continue;
                    };
                    agent_rows.push(AgentRowSnapshot {
                        pane,
                        project_name: project.name.clone(),
                        project_path: project.path.clone(),
                        tab_name: tab_name.clone(),
                        agent: entry.agent.clone(),
                        title: entry.display_title(),
                        state: entry.state,
                        focused: self.selected == Some(project.id) && self.focused == pane,
                        unseen: entry.unseen,
                    });
                }
            }
        }
        agent_rows.sort_by_key(|row| row.state.map_or(4, AgentState::priority));

        SidebarSnapshot {
            projects: project_rows,
            agents: agent_rows,
            agents_collapsed: self.agents_collapsed,
            update_notice,
            remote_active: self.remote_handle.is_some(),
        }
    }

    /// The project's path when its directory no longer exists on disk.
    pub(super) fn missing_project_path(&self, project_id: i64, cx: &App) -> Option<String> {
        let workspace = self.workspace.read(cx);
        let project = workspace.project(project_id)?;
        (!Path::new(&project.path).is_dir()).then(|| project.path.clone())
    }

    /// If the project's directory is missing, show the error banner and return
    /// `true` so terminal-creating actions stop instead of spawning into a
    /// deleted directory.
    pub(super) fn block_if_missing_project(
        &mut self,
        project_id: i64,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(path) = self.missing_project_path(project_id, cx) else {
            return false;
        };
        self.store_error = Some(format!("项目目录不存在：{path}"));
        cx.notify();
        true
    }

    /// Show a project, waking a dormant one with a fresh terminal. A collapsed
    /// repository group is expanded so the selected worktree becomes visible.
    pub(super) fn open_project(
        &mut self,
        project_id: i64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.workspace.read(cx).project(project_id).is_none() {
            return;
        }
        let missing_path = self.missing_project_path(project_id, cx);
        self.expand_repository_group(project_id, cx);
        let has_panes = self
            .tabs_by_project
            .get(&project_id)
            .is_some_and(|tabs| !tabs.panes().is_empty());
        if !has_panes {
            if let Some(path) = missing_path {
                self.store_error = Some(format!("项目目录不存在：{path}"));
                self.select_project(project_id, cx);
                self.focus_terminal(window, cx);
                cx.notify();
                return;
            }
            self.ensure_project_layout(project_id, cx);
        }
        self.select_project(project_id, cx);
        self.focus_terminal(window, cx);
        cx.notify();
    }

    /// Expand the repository group containing `project_id`, when collapsed.
    fn expand_repository_group(&mut self, project_id: i64, cx: &Context<Self>) {
        let parent = self
            .workspace
            .read(cx)
            .project(project_id)
            .and_then(|project| project.parent_id);
        if let Some(parent) = parent
            && self.collapsed_groups.remove(&parent)
        {
            self.persist_collapsed_groups();
        }
    }

    pub(super) fn persist_collapsed_groups(&self) {
        let mut ids: Vec<i64> = self.collapsed_groups.iter().copied().collect();
        ids.sort_unstable();
        if let Ok(json) = serde_json::to_string(&ids) {
            let _ = crate::db::set_setting(crate::db::SETTING_SIDEBAR_COLLAPSED_GROUPS, &json);
        }
    }

    pub(super) fn handle_sidebar_action(
        &mut self,
        action: SidebarAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match action {
            SidebarAction::OpenProjectFolder => self.add_project(cx),
            SidebarAction::OpenFolderPath(path) => {
                let path = PathBuf::from(path);
                if path.is_dir() {
                    self.finish_add_project(path, cx);
                }
            }
            SidebarAction::NewProjectTerminal => self.new_project_terminal(window, cx),
            SidebarAction::SelectProject(project_id) => self.open_project(project_id, window, cx),
            SidebarAction::ToggleGroupCollapse(project_id) => {
                if !self.collapsed_groups.remove(&project_id) {
                    self.collapsed_groups.insert(project_id);
                }
                self.persist_collapsed_groups();
                cx.notify();
            }
            SidebarAction::MoveProject {
                id,
                target_id,
                after,
            } => {
                self.workspace.update(cx, |workspace, cx| {
                    workspace.move_project(id, target_id, after, cx)
                });
                self.refresh_project_branches(cx);
                self.persist_workspace(cx);
                cx.notify();
            }
            SidebarAction::NewTerminal(project_id) => {
                self.add_terminal(Some(project_id), cx);
                self.focus_terminal(window, cx);
                cx.notify();
            }
            SidebarAction::PromptCreateWorktree(project_id) => {
                self.prompt_create_worktree(project_id, window, cx);
            }
            SidebarAction::PromptOpenWorktree(project_id) => {
                self.prompt_open_worktree(project_id, window, cx);
            }
            SidebarAction::PromptRenameProject(project_id) => {
                self.prompt_rename_project(project_id, window, cx);
            }
            SidebarAction::ConfirmDeleteProject(project_id) => {
                self.confirm_delete_project(project_id, window, cx);
            }
            SidebarAction::ConfirmRemoveWorktree(project_id) => {
                self.confirm_remove_worktree(project_id, window, cx);
            }
            SidebarAction::RevealInFinder(path) => reveal_in_finder(path, cx),
            SidebarAction::CopyText(text) => {
                cx.write_to_clipboard(ClipboardItem::new_string(text));
            }
            SidebarAction::ToggleAgentsCollapsed => {
                self.agents_collapsed = !self.agents_collapsed;
                cx.notify();
            }
            SidebarAction::RevealAgent(pane) => {
                self.reveal_agent(pane, window, cx);
            }
            SidebarAction::OpenSettings(show_updates) => {
                self.open_settings(show_updates, cx);
            }
            SidebarAction::OpenMobileConnect => {
                self.open_mobile_connect_dialog(window, cx);
            }
        }
    }

    /// Switch to the row's project/tab and focus its pane without clearing its
    /// status: a live agent stays in the list for its entire lifetime.
    pub(super) fn reveal_agent(
        &mut self,
        pane: PaneId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.focus_pane_from_user(pane, cx);
        self.focus_terminal(window, cx);
        cx.notify();
    }
}

/// Probe the checked-out git branch for each project/worktree path. `None`
/// records a failed or non-git probe so the caller can keep the previous value.
fn probe_project_branches(projects: Vec<(i64, PathBuf)>) -> HashMap<i64, Option<String>> {
    let mut branches = HashMap::with_capacity(projects.len());
    for (id, path) in projects {
        branches.insert(id, crate::git::repo_branch(&path));
    }
    branches
}

/// Build the sidebar's project tree: every project is listed, and a linked
/// worktree always nests below its repository row. Projects whose parent is
/// missing or part of a parent cycle fall back to top-level rows so nothing is
/// hidden.
fn sidebar_project_tree(projects: &[Project]) -> Vec<(&Project, Vec<&Project>)> {
    let ids: HashSet<i64> = projects.iter().map(|project| project.id).collect();
    let parent_of = |project: &Project| {
        project
            .parent_id
            .filter(|parent| *parent != project.id && ids.contains(parent))
    };

    let mut grouped = Vec::with_capacity(projects.len());
    let mut seen = HashSet::with_capacity(projects.len());
    for project in projects {
        if parent_of(project).is_some() || !seen.insert(project.id) {
            continue;
        }
        let mut children = Vec::new();
        for worktree in projects
            .iter()
            .filter(|worktree| parent_of(worktree) == Some(project.id))
        {
            if seen.insert(worktree.id) {
                children.push(worktree);
            }
        }
        grouped.push((project, children));
    }
    // Fallback for any degenerate cycle in parent_id links.
    for project in projects {
        if seen.insert(project.id) {
            grouped.push((project, Vec::new()));
        }
    }
    grouped
}

/// Muted git metadata a sidebar row shows after its name: only what is
/// unusual. Worktrees show their branch when it differs from their name;
/// other projects show a branch only when it is neither `main`/`master` nor
/// the project's own name.
fn project_git_tail(is_worktree: bool, name: &str, branch: Option<&str>) -> Option<String> {
    let branch = branch?.trim();
    if branch.is_empty() || branch.eq_ignore_ascii_case(name) {
        return None;
    }
    if !is_worktree && (branch == "main" || branch == "master") {
        return None;
    }
    Some(branch.to_string())
}

/// Show `path` in a Finder window without blocking the UI thread.
fn reveal_in_finder(path: String, cx: &mut App) {
    cx.background_executor()
        .spawn(async move {
            let _ = std::process::Command::new("/usr/bin/open")
                .arg("--")
                .arg(path)
                .status();
        })
        .detach();
}

#[cfg(test)]
mod tests {
    use super::{project_git_tail, sidebar_project_tree};
    use crate::db::Project;

    fn project(id: i64, parent: Option<i64>) -> Project {
        Project {
            id,
            name: format!("p{id}"),
            path: format!("/repo/{id}"),
            parent_id: parent,
        }
    }

    #[test]
    fn worktrees_always_nest_under_their_repository() {
        let projects = [project(1, None), project(2, Some(1)), project(3, None)];

        let grouped = sidebar_project_tree(&projects);
        assert_eq!(grouped.len(), 2);
        assert_eq!(grouped[0].0.id, 1);
        assert_eq!(
            grouped[0].1.iter().map(|p| p.id).collect::<Vec<_>>(),
            vec![2]
        );
        assert_eq!(grouped[1].0.id, 3);
        assert!(grouped[1].1.is_empty());
    }

    #[test]
    fn git_tail_shows_only_unusual_branches() {
        assert_eq!(project_git_tail(false, "kumu", Some("main")), None);
        assert_eq!(project_git_tail(false, "kumu", Some("master")), None);
        assert_eq!(project_git_tail(false, "kumu", Some("kumu")), None);
        assert_eq!(
            project_git_tail(false, "kumu", Some("feat/login")),
            Some("feat/login".into())
        );
        assert_eq!(
            project_git_tail(true, "kumu-feat", Some("feat/login")),
            Some("feat/login".into())
        );
        assert_eq!(
            project_git_tail(true, "feat/login", Some("feat/login")),
            None
        );
        assert_eq!(project_git_tail(false, "kumu", None), None);
    }

    #[test]
    fn orphaned_worktrees_and_cycles_still_appear() {
        // Parent row missing: the worktree is still shown at top level.
        let orphan = [project(2, Some(99))];
        let grouped = sidebar_project_tree(&orphan);
        assert_eq!(grouped.len(), 1);
        assert_eq!(grouped[0].0.id, 2);

        // A parent cycle must not hide either row.
        let cycle = [project(1, Some(2)), project(2, Some(1))];
        let mut ids: Vec<i64> = sidebar_project_tree(&cycle)
            .into_iter()
            .map(|(project, _)| project.id)
            .collect();
        ids.sort_unstable();
        assert_eq!(ids, vec![1, 2]);
    }
}

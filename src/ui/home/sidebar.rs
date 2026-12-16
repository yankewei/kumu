//! Left column host adapter: builds [`SidebarSnapshot`] for the Pure Rust NSH
//! sidebar (`sidebar_nsh.rs`) and handles [`SidebarAction`] callbacks.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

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

    /// Watch the working directory of single-pane projects so `cd`ing inside a
    /// terminal automatically updates its project name, path, and worktree
    /// grouping without a folder picker. Projects with multiple tabs or split
    /// panes stay anchored so temporary navigation does not disturb layouts.
    pub(super) fn start_terminal_directory_watcher(&self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let mut last_dirs: HashMap<i64, String> = HashMap::new();
            loop {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(600))
                    .await;
                let Ok(active_entries) = this.update(cx, |app, cx| {
                    app.window_active
                        .then(|| app.single_pane_terminal_directories(cx))
                }) else {
                    break;
                };
                let Some(entries) = active_entries else {
                    continue;
                };
                let changed: Vec<(i64, PaneId, String)> = entries
                    .iter()
                    .filter(|(pid, _, dir)| last_dirs.get(pid) != Some(dir))
                    .cloned()
                    .collect();
                if changed.is_empty() {
                    last_dirs = entries
                        .into_iter()
                        .map(|(pid, _, dir)| (pid, dir))
                        .collect();
                    continue;
                }
                let next_dirs = this.update(cx, |app, cx| {
                    for (project_id, pane, dir) in changed {
                        app.sync_single_pane_project_dir(project_id, pane, &dir, cx);
                    }
                    app.single_pane_terminal_directories(cx)
                });
                let Ok(next_dirs) = next_dirs else {
                    return;
                };
                last_dirs = next_dirs
                    .into_iter()
                    .map(|(pid, _, dir)| (pid, dir))
                    .collect();
            }
        })
        .detach();
    }

    /// Live `(project_id, pane_id, cwd)` entries for projects that currently
    /// own exactly one terminal pane.
    fn single_pane_terminal_directories(&self, cx: &Context<Self>) -> Vec<(i64, PaneId, String)> {
        let workspace = self.workspace.read(cx);
        let mut entries = Vec::new();
        for (&project_id, tabs) in &self.tabs_by_project {
            let panes = tabs.panes();
            if panes.len() != 1 {
                continue;
            }
            let pane = panes[0];
            if let Some(cwd) = workspace.pane_cwd(pane.0) {
                entries.push((project_id, pane, cwd));
            }
        }
        entries
    }

    fn sync_single_pane_project_dir(
        &mut self,
        project_id: i64,
        pane: PaneId,
        cwd: &str,
        cx: &mut Context<Self>,
    ) {
        // Re-check right before mutating in case the user split or added a tab
        // since the snapshot was collected.
        let still_single_pane = self
            .tabs_by_project
            .get(&project_id)
            .is_some_and(|tabs| tabs.panes() == vec![pane]);
        if !still_single_pane {
            return;
        }
        let outcome = self.workspace.update(cx, |workspace, cx| {
            workspace.sync_project_directory(project_id, cwd, cx)
        });
        match outcome {
            None => {}
            Some(ProjectDirSync::Updated { id, path_changed }) => {
                if path_changed {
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
            Some(ProjectDirSync::Migrate {
                target_id,
                removed_source,
            }) => {
                self.migrate_single_pane_project(project_id, target_id, pane, removed_source, cx);
            }
        }
    }

    /// Move a single-pane project's sole tab into `target_id` without killing
    /// or restarting its PTY process.
    fn migrate_single_pane_project(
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
        let Some(source_tabs) = self.tabs_by_project.remove(&source_id) else {
            return;
        };
        let Some(tab) = source_tabs.tabs.into_iter().next() else {
            return;
        };
        let was_selected = self.selected == Some(source_id);
        let target_was_empty = !self.tabs_by_project.contains_key(&target_id);
        let target_was_selected = self.selected == Some(target_id);

        if let Some(target_tabs) = self.tabs_by_project.get_mut(&target_id) {
            target_tabs.tabs.push(tab);
            if was_selected {
                target_tabs.selected = target_tabs.tabs.len() - 1;
            }
        } else {
            self.tabs_by_project.insert(
                target_id,
                ProjectTabs {
                    tabs: vec![tab],
                    selected: 0,
                },
            );
        }

        if was_selected {
            self.selected = Some(target_id);
            self.focused = pane;
        } else if target_was_selected && target_was_empty {
            self.focused = pane;
            self.pending_focus = Some(pane);
        }

        self.workspace.update(cx, |workspace, _| {
            workspace.reattach_pane_project(pane.0, target_id)
        });
        if let Some(view) = self.panes.get(&pane).cloned() {
            view.update(cx, |view, _| view.set_project_id(target_id));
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

    /// Whether branch labels can be seen right now, so the periodic probe has a
    /// consumer.
    fn branch_rows_visible(&self) -> bool {
        self.window_active && self.open_plugin == Some(crate::plugins::sessions::ID)
    }

    fn project_branch_paths(&self, cx: &Context<Self>) -> Vec<(i64, PathBuf)> {
        if self.open_plugin != Some(crate::plugins::sessions::ID) {
            return Vec::new();
        }
        let Some(selected) = self.selected else {
            return Vec::new();
        };
        let workspace = self.workspace.read(cx);
        let projects = workspace.projects();
        let Some(root) = super::plugins_host::repository_root(projects, selected) else {
            return Vec::new();
        };
        projects
            .iter()
            .filter(|project| {
                super::plugins_host::repository_root(projects, project.id) == Some(root)
            })
            .map(|project| (project.id, PathBuf::from(&project.path)))
            .collect()
    }

    fn apply_project_branches(&mut self, branches: HashMap<i64, String>, cx: &mut Context<Self>) {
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

        // Only projects with live terminals appear in the sidebar. A worktree
        // nests below its parent repository when that parent is also open;
        // otherwise it stands alone as a top-level project row.
        let own_terminals: HashSet<i64> = projects
            .iter()
            .filter(|project| {
                self.tabs_by_project
                    .get(&project.id)
                    .is_some_and(|tabs| !tabs.panes().is_empty())
            })
            .map(|project| project.id)
            .collect();
        let grouped = sidebar_project_tree(projects, &own_terminals);

        // A status change the user has not looked at yet keeps its project
        // marked, so a change in a background project is not silent.
        let unseen_projects: HashSet<i64> = self
            .tabs_by_project
            .iter()
            .filter(|(_, tabs)| {
                tabs.panes().iter().any(|pane| {
                    self.agent_status
                        .get(pane)
                        .is_some_and(|entry| entry.unseen)
                })
            })
            .map(|(project, _)| *project)
            .collect();

        let is_unread = |project_id: i64| {
            self.unread_notifications
                .values()
                .any(|&pid| pid == project_id)
                || unseen_projects.contains(&project_id)
        };

        let mut ordered_projects: Vec<&Project> = Vec::with_capacity(own_terminals.len());
        let mut project_rows: Vec<ProjectRowSnapshot> = Vec::with_capacity(own_terminals.len());
        for (project, children) in grouped {
            ordered_projects.push(project);
            let has_active_child = children.iter().any(|wt| self.selected == Some(wt.id));
            project_rows.push(ProjectRowSnapshot {
                id: project.id,
                name: project.name.clone(),
                path: project.path.clone(),
                kind: ProjectRowKind::Project,
                is_worktree: workspace.is_project_worktree(project.id),
                repo_name: None,
                active: self.selected == Some(project.id),
                has_active_child,
                unread: is_unread(project.id),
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
                    active: self.selected == Some(worktree.id),
                    has_active_child: false,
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

    pub(super) fn handle_sidebar_action(
        &mut self,
        action: SidebarAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match action {
            SidebarAction::NewProjectTerminal => self.new_project_terminal(window, cx),
            SidebarAction::SelectProject(project_id) => {
                self.select_project(project_id, cx);
                self.focus_terminal(window, cx);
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

/// Probe the checked-out git branch for each project/worktree path.
fn probe_project_branches(projects: Vec<(i64, PathBuf)>) -> HashMap<i64, String> {
    let mut branches = HashMap::with_capacity(projects.len());
    for (id, path) in projects {
        if let Some(branch) = crate::git::repo_branch(&path) {
            branches.insert(id, branch);
        }
    }
    branches
}

/// Build the sidebar's visible project tree: only projects with live terminals
/// are shown; a linked worktree nests below its parent project only while that
/// parent is also open, and otherwise stands alone at top level.
fn sidebar_project_tree<'a>(
    projects: &'a [Project],
    own_terminals: &HashSet<i64>,
) -> Vec<(&'a Project, Vec<&'a Project>)> {
    let is_nested = |project: &Project| {
        project
            .parent_id
            .is_some_and(|parent| parent != project.id && own_terminals.contains(&parent))
    };

    let mut grouped = Vec::new();
    let mut seen = HashSet::with_capacity(own_terminals.len());
    for project in projects {
        if !own_terminals.contains(&project.id) || is_nested(project) || !seen.insert(project.id) {
            continue;
        }
        let mut children = Vec::new();
        for wt in projects.iter().filter(|wt| {
            wt.parent_id == Some(project.id)
                && wt.id != project.id
                && own_terminals.contains(&wt.id)
        }) {
            if seen.insert(wt.id) {
                children.push(wt);
            }
        }
        grouped.push((project, children));
    }
    // Fallback for any degenerate cycle in parent_id links.
    for project in projects {
        if own_terminals.contains(&project.id) && seen.insert(project.id) {
            grouped.push((project, Vec::new()));
        }
    }
    grouped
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
    use super::sidebar_project_tree;
    use crate::db::Project;
    use std::collections::HashSet;

    fn project(id: i64, parent: Option<i64>) -> Project {
        Project {
            id,
            name: format!("p{id}"),
            path: format!("/repo/{id}"),
            parent_id: parent,
        }
    }

    #[test]
    fn worktree_stands_alone_until_its_parent_is_also_open() {
        let projects = [project(1, None), project(2, Some(1)), project(3, None)];

        // Only the worktree has a terminal: shown standalone without an empty parent header.
        let alone = sidebar_project_tree(&projects, &HashSet::from([2]));
        assert_eq!(alone.len(), 1);
        assert_eq!(alone[0].0.id, 2);
        assert!(alone[0].1.is_empty());

        // Once the parent repo is also open, the worktree nests under it.
        let grouped = sidebar_project_tree(&projects, &HashSet::from([1, 2]));
        assert_eq!(grouped.len(), 1);
        assert_eq!(grouped[0].0.id, 1);
        assert_eq!(
            grouped[0].1.iter().map(|p| p.id).collect::<Vec<_>>(),
            vec![2]
        );
    }
}

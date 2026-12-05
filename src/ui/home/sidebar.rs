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
use crate::app::core::path_is_within;
use crate::app::layout::PaneId;
use crate::db::Project;
use crate::updates::UpdateStatus;

impl KumuApp {
    /// Periodically probe each checkout's current git branch off the UI thread
    /// so both the sidebar and sessions drawer can show branch switches.
    ///
    /// The probe only runs while the sidebar or sessions drawer can show the
    /// result; a background app must not keep spawning `git` for every project.
    /// Showing the sidebar refreshes immediately.
    pub(super) fn start_project_branch_watcher(&self, cx: &mut Context<Self>) {
        self.refresh_project_branches(cx);
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(std::time::Duration::from_secs(3))
                    .await;
                let Ok((projects, show)) = this.update(cx, |app, cx| {
                    (
                        app.project_branch_paths(cx, app.sidebar_visible),
                        app.branch_rows_visible(),
                    )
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

    /// Trigger an immediate background probe of project/worktree branches (e.g.
    /// right after adding one).
    pub(super) fn refresh_project_branches(&self, cx: &mut Context<Self>) {
        let projects = self.project_branch_paths(cx, true);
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

    /// Watch the working directory of every live terminal, so a shell that
    /// `cd`s into a new repository adds that project to the sidebar without the
    /// folder picker. OSC 7 is not configured in every shell, so this polls the
    /// shell process instead of waiting for a terminal report.
    pub(super) fn start_terminal_directory_watcher(&self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let mut last_dirs: HashSet<String> = HashSet::new();
            loop {
                cx.background_executor()
                    .timer(std::time::Duration::from_secs(1))
                    .await;
                let Ok(dirs) = this.update(cx, |app, cx| app.live_terminal_directories(cx)) else {
                    break;
                };
                let current: HashSet<String> = dirs.iter().cloned().collect();
                if current == last_dirs {
                    continue;
                }
                last_dirs = current;
                let result = this.update(cx, |app, cx| {
                    for dir in &dirs {
                        app.workspace.update(cx, |workspace, cx| {
                            workspace.note_terminal_directory(dir, cx)
                        });
                    }
                    // A directory that left a visible project changes which
                    // sidebar rows should exist even when no project was added.
                    cx.notify();
                });
                if result.is_err() {
                    return;
                }
            }
        })
        .detach();
    }

    /// The distinct working directories of the panes currently open.
    fn live_terminal_directories(&self, cx: &Context<Self>) -> Vec<String> {
        if !self.window_active {
            return Vec::new();
        }
        let workspace = self.workspace.read(cx);
        let mut seen = HashSet::new();
        self.tabs_by_project
            .values()
            .flat_map(|tabs| tabs.panes())
            .filter_map(|pane| workspace.pane_cwd(pane.0))
            .filter(|dir| seen.insert(dir.clone()))
            .collect()
    }

    /// Whether branch labels can be seen right now, so the periodic probe has a
    /// consumer. A stale label for at most one interval is cheaper than probing
    /// while the window and both surfaces are hidden.
    fn branch_rows_visible(&self) -> bool {
        self.window_active
            && (self.sidebar_visible || self.open_plugin == Some(crate::plugins::sessions::ID))
    }

    fn project_branch_paths(
        &self,
        cx: &Context<Self>,
        include_root_projects: bool,
    ) -> Vec<(i64, PathBuf)> {
        let workspace = self.workspace.read(cx);
        let projects = workspace.projects();
        let mut project_ids = HashSet::new();

        if include_root_projects {
            for project in projects.iter().filter(|project| {
                // Probe a checkout when its own row can show a branch, or when
                // worktrees need the repository header above them. A hidden,
                // empty standalone project needs neither.
                (self
                    .tabs_by_project
                    .get(&project.id)
                    .is_some_and(|tabs| !tabs.panes().is_empty())
                    || projects
                        .iter()
                        .any(|candidate| candidate.parent_id == Some(project.id)))
                    && project.parent_id.is_none_or(|parent| {
                        parent == project.id
                            || !projects.iter().any(|candidate| candidate.id == parent)
                    })
            }) {
                project_ids.insert(project.id);
            }
        }

        if self.open_plugin == Some(crate::plugins::sessions::ID)
            && let Some(selected) = self.selected
            && let Some(root) = super::plugins_host::repository_root(projects, selected)
        {
            project_ids.extend(
                projects
                    .iter()
                    .filter(|project| {
                        super::plugins_host::repository_root(projects, project.id) == Some(root)
                    })
                    .map(|project| project.id),
            );
        }

        projects
            .iter()
            .filter(|project| project_ids.contains(&project.id))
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

        // A project row is only useful while a terminal works there. Panes
        // keep their owning project visible; a terminal that `cd`ed into
        // another checkout also keeps that checkout's row alive.
        let terminal_dirs: Vec<PathBuf> = self
            .tabs_by_project
            .values()
            .flat_map(|tabs| tabs.panes())
            .filter_map(|pane| workspace.pane_cwd(pane.0))
            .map(PathBuf::from)
            .collect();
        let own_terminals: HashSet<i64> = projects
            .iter()
            .filter(|project| {
                self.tabs_by_project
                    .get(&project.id)
                    .is_some_and(|tabs| !tabs.panes().is_empty())
                    || terminal_dirs
                        .iter()
                        .any(|dir| path_is_within(dir, Path::new(&project.path)))
            })
            .map(|project| project.id)
            .collect();
        let visible = visible_projects(projects, &own_terminals);

        // Order root repositories with their worktrees directly below them.
        let mut ordered_projects: Vec<(&crate::db::Project, bool)> =
            Vec::with_capacity(projects.len());
        let mut seen = HashSet::with_capacity(projects.len());
        let roots = projects.iter().filter(|project| {
            visible.contains(&project.id)
                && project.parent_id.is_none_or(|parent| {
                    parent == project.id || !projects.iter().any(|candidate| candidate.id == parent)
                })
        });
        for project in roots {
            if seen.insert(project.id) {
                ordered_projects.push((project, false));
            }
            for worktree in projects
                .iter()
                .filter(|worktree| worktree.parent_id == Some(project.id))
            {
                if seen.insert(worktree.id) {
                    ordered_projects.push((worktree, true));
                }
            }
        }
        for project in projects {
            if seen.insert(project.id) {
                ordered_projects.push((project, false));
            }
        }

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

        let mut project_rows: Vec<ProjectRowSnapshot> = Vec::with_capacity(projects.len() * 2);
        let mut root_seen = HashSet::with_capacity(projects.len());
        let roots = projects.iter().filter(|project| {
            visible.contains(&project.id)
                && project.parent_id.is_none_or(|parent| {
                    parent == project.id || !projects.iter().any(|candidate| candidate.id == parent)
                })
        });
        for project in roots {
            if !root_seen.insert(project.id) {
                continue;
            }
            let children: Vec<&crate::db::Project> = projects
                .iter()
                .filter(|wt| {
                    wt.parent_id == Some(project.id)
                        && visible.contains(&wt.id)
                        && root_seen.insert(wt.id)
                })
                .collect();

            if let Some(branch) = self.project_branches.get(&project.id) {
                let has_active_child = self.selected == Some(project.id)
                    || children.iter().any(|wt| self.selected == Some(wt.id));
                project_rows.push(ProjectRowSnapshot {
                    id: project.id,
                    name: project.name.clone(),
                    path: project.path.clone(),
                    kind: ProjectRowKind::RepoHeader,
                    repo_name: None,
                    active: false,
                    has_active_child,
                    unread: false,
                });
                // The main checkout's own row disappears with its last
                // terminal; the repository header stays to group visible
                // worktrees below it.
                if own_terminals.contains(&project.id) {
                    project_rows.push(ProjectRowSnapshot {
                        id: project.id,
                        name: branch.clone(),
                        path: project.path.clone(),
                        kind: ProjectRowKind::MainWorktree,
                        repo_name: Some(project.name.clone()),
                        active: self.selected == Some(project.id),
                        has_active_child: false,
                        unread: is_unread(project.id),
                    });
                }
            } else {
                project_rows.push(ProjectRowSnapshot {
                    id: project.id,
                    name: project.name.clone(),
                    path: project.path.clone(),
                    kind: ProjectRowKind::PlainProject,
                    repo_name: None,
                    active: self.selected == Some(project.id),
                    has_active_child: false,
                    unread: is_unread(project.id),
                });
            }

            for worktree in children {
                project_rows.push(ProjectRowSnapshot {
                    id: worktree.id,
                    name: worktree.name.clone(),
                    path: worktree.path.clone(),
                    kind: ProjectRowKind::LinkedWorktree,
                    repo_name: Some(project.name.clone()),
                    active: self.selected == Some(worktree.id),
                    has_active_child: false,
                    unread: is_unread(worktree.id),
                });
            }
        }
        for project in projects {
            if visible.contains(&project.id) && root_seen.insert(project.id) {
                project_rows.push(ProjectRowSnapshot {
                    id: project.id,
                    name: project.name.clone(),
                    path: project.path.clone(),
                    kind: ProjectRowKind::PlainProject,
                    repo_name: None,
                    active: self.selected == Some(project.id),
                    has_active_child: false,
                    unread: is_unread(project.id),
                });
            }
        }

        let mut agent_rows = Vec::new();
        for (project, _) in &ordered_projects {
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
            SidebarAction::AddProject => self.add_project(cx),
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

/// Projects that still have a terminal, plus every ancestor needed to keep a
/// visible worktree attached to its repository header.
fn visible_projects(projects: &[Project], own_terminals: &HashSet<i64>) -> HashSet<i64> {
    let mut visible = own_terminals.clone();
    for project in projects {
        if !visible.contains(&project.id) {
            continue;
        }
        let mut parent = project.parent_id;
        for _ in 0..=projects.len() {
            let Some(parent_id) = parent else {
                break;
            };
            if parent_id == project.id {
                break;
            }
            visible.insert(parent_id);
            parent = projects
                .iter()
                .find(|candidate| candidate.id == parent_id)
                .and_then(|candidate| candidate.parent_id);
        }
    }
    visible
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
    use super::visible_projects;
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
    fn a_visible_worktree_keeps_its_repository_header_visible() {
        let projects = [project(1, None), project(2, Some(1)), project(3, None)];
        let visible = visible_projects(&projects, &HashSet::from([2]));

        assert!(visible.contains(&1), "repository header");
        assert!(visible.contains(&2), "worktree with a terminal");
        assert!(!visible.contains(&3), "unrelated empty project");
    }
}

use std::time::Duration;

use gpui::*;

use super::{AgentEntry, KumuApp, agent_display_name, shell_prompt, submits_after_paste};
use crate::agent::launch::{PaneLaunch, normalize_cwd_override};
use crate::app::layout::{PaneId, ProjectTabs, SplitAxis};
use crate::nsh_ui::toast::ToastItem;
use crate::plugins::{
    PaneTarget, PluginHost, PluginProject, PluginSpec, SendOutcome, SessionHostTools,
    SessionMutation, SessionOpenRequest,
};
use crate::term::KeyInput;
use crate::theme::KumuTheme;

/// The plugin panel's opening width and the range its divider allows.
pub(super) const PLUGIN_WIDTH: f32 = 300.;
pub(super) const PLUGIN_MIN_WIDTH: f32 = 240.;
pub(super) const PLUGIN_MAX_WIDTH: f32 = 480.;

/// Safety upper bound before clearing deferred terminal resizes or a closed
/// plugin view if the NSH settle callback never arrives.
const PANEL_SETTLE_FALLBACK: Duration = Duration::from_millis(360);

/// Parameters for resuming a recorded conversation inside a project.
pub(super) struct ResumeSessionSpec<'a> {
    pub(super) project_id: i64,
    pub(super) agent: &'a str,
    pub(super) session_id: &'a str,
    pub(super) cwd: &'a str,
    pub(super) new_tab: bool,
}

impl KumuApp {
    /// The project a plugin panel shows, if one is selected.
    pub(super) fn plugin_project(&self, cx: &App) -> Option<PluginProject> {
        self.selected
            .and_then(|id| self.workspace.read(cx).project(id))
            .map(PluginProject::from)
    }

    /// How plugins hand text to the user's terminal. A panel names the pane it
    /// writes to, and the window resolves it only when the send happens, so a
    /// closed pane is an error rather than text aimed at a stale id.
    pub(super) fn plugin_host(&self, cx: &Context<Self>) -> PluginHost {
        let home = cx.entity().downgrade();
        let listing = home.clone();
        let sheet_opener = home.clone();
        let sheet_closer = home.clone();
        let all_panes_home = home.clone();
        let list_sessions_home = home.clone();
        let mutate_sessions_home = home.clone();
        let open_session_home = home.clone();
        PluginHost::with_panes(
            move |project, pane, text, cx| {
                let Some(home) = home.upgrade() else {
                    return Err("窗口已关闭".to_string());
                };
                home.update(cx, |app, cx| app.send_text_to_pane(project, pane, text, cx))
            },
            move |project, cx| {
                listing
                    .upgrade()
                    .map(|home| home.read(cx).plugin_panes(project, cx))
                    .unwrap_or_default()
            },
        )
        .with_sheet_tools(
            move |view, _window, cx| {
                if let Some(home) = sheet_opener.upgrade() {
                    home.update(cx, |app, cx| {
                        app.active_sheet = Some(view);
                        cx.notify();
                    });
                }
            },
            move |window, cx| {
                if let Some(home) = sheet_closer.upgrade() {
                    home.update(cx, |app, cx| {
                        app.active_sheet = None;
                        app.focus_terminal(window, cx);
                        cx.notify();
                    });
                }
            },
        )
        .with_session_tools(SessionHostTools::new(
            move |project, cx| {
                all_panes_home
                    .upgrade()
                    .map(|home| home.read(cx).project_all_panes(project, cx))
                    .unwrap_or_default()
            },
            move |project, cx| {
                list_sessions_home
                    .upgrade()
                    .map(|home| {
                        home.read(cx)
                            .workspace
                            .read(cx)
                            .project_agent_sessions(project)
                    })
                    .unwrap_or_default()
            },
            move |op, cx| {
                if let Some(home) = mutate_sessions_home.upgrade() {
                    home.update(cx, |app, cx| {
                        let ws = app.workspace.read(cx);
                        match op {
                            SessionMutation::SetPinned {
                                project_id,
                                agent,
                                session_id,
                                pinned,
                            } => {
                                ws.set_agent_session_pinned(project_id, &agent, &session_id, pinned)
                            }
                            SessionMutation::Rename {
                                project_id,
                                agent,
                                session_id,
                                title,
                            } => ws.rename_agent_session(project_id, &agent, &session_id, &title),
                            SessionMutation::Delete {
                                project_id,
                                agent,
                                session_id,
                            } => ws.delete_agent_session(project_id, &agent, &session_id),
                        }
                        cx.notify();
                    });
                }
            },
            move |req, window, cx| {
                if let Some(home) = open_session_home.upgrade() {
                    home.update(cx, |app, cx| {
                        app.handle_session_open_request(req, window, cx)
                    });
                }
            },
        ))
    }

    /// The panes a plugin may hand text to, in layout order. For agent panes,
    /// uses `AgentEntry::display_title()` (session title > first prompt > OSC
    /// title > agent name) alongside the agent id and live status.
    pub(super) fn plugin_panes(&self, project: i64, cx: &App) -> Vec<PaneTarget> {
        let Some(tabs) = self.tabs_by_project.get(&project) else {
            return Vec::new();
        };
        let Some(tab) = tabs.active() else {
            return Vec::new();
        };
        let tab_name = Self::tab_name(tabs, tabs.selected);
        let focused = tab.focused;
        let workspace = self.workspace.read(cx);
        tab.layout
            .panes()
            .into_iter()
            .enumerate()
            .map(|(index, pane)| {
                let agent_entry = self.agent_status.get(&pane);
                let agent = agent_entry.map(|entry| entry.agent.clone()).or_else(|| {
                    match self.launches.get(&pane) {
                        Some(PaneLaunch::Agent { agent, .. }) => Some(agent.clone()),
                        _ => None,
                    }
                });
                let state = agent_entry.and_then(|entry| entry.state);
                let agent_session_id = match self.launches.get(&pane) {
                    Some(PaneLaunch::Agent { session, .. }) => session.clone(),
                    _ => None,
                };
                let title = agent_entry
                    .map(AgentEntry::display_title)
                    .filter(|label| !label.is_empty())
                    .or_else(|| {
                        workspace
                            .terminal_handle(pane.0)
                            .map(|term| term.label())
                            .filter(|label| !label.is_empty())
                    })
                    .or_else(|| agent.as_deref().and_then(agent_display_name))
                    .unwrap_or_else(|| "终端".to_string());
                PaneTarget {
                    pane: pane.0,
                    ordinal: index + 1,
                    tab_name: tab_name.clone(),
                    title,
                    agent,
                    agent_session_id,
                    state,
                    focused: pane == focused,
                }
            })
            .collect()
    }

    /// Every pane across all tabs of `project`, so the Sessions drawer knows
    /// which recorded conversations are already running in background tabs.
    pub(super) fn project_all_panes(&self, project: i64, cx: &App) -> Vec<PaneTarget> {
        let Some(tabs) = self.tabs_by_project.get(&project) else {
            return Vec::new();
        };
        let workspace = self.workspace.read(cx);
        let active_tab = tabs.selected;
        let mut out = Vec::new();
        for (tab_idx, tab) in tabs.tabs.iter().enumerate() {
            let tab_name = Self::tab_name(tabs, tab_idx);
            let is_active_tab = tab_idx == active_tab && self.selected == Some(project);
            for (index, pane) in tab.layout.panes().into_iter().enumerate() {
                let agent_entry = self.agent_status.get(&pane);
                let agent = agent_entry.map(|entry| entry.agent.clone()).or_else(|| {
                    match self.launches.get(&pane) {
                        Some(PaneLaunch::Agent { agent, .. }) => Some(agent.clone()),
                        _ => None,
                    }
                });
                let state = agent_entry.and_then(|entry| entry.state);
                let agent_session_id = match self.launches.get(&pane) {
                    Some(PaneLaunch::Agent { session, .. }) => session.clone(),
                    _ => None,
                };
                let title = agent_entry
                    .map(AgentEntry::display_title)
                    .filter(|label| !label.is_empty())
                    .or_else(|| {
                        workspace
                            .terminal_handle(pane.0)
                            .map(|term| term.label())
                            .filter(|label| !label.is_empty())
                    })
                    .or_else(|| agent.as_deref().and_then(agent_display_name))
                    .unwrap_or_else(|| "终端".to_string());
                out.push(PaneTarget {
                    pane: pane.0,
                    ordinal: index + 1,
                    tab_name: tab_name.clone(),
                    title,
                    agent,
                    agent_session_id,
                    state,
                    focused: is_active_tab && pane == tab.focused,
                });
            }
        }
        out
    }

    /// Resume a recorded conversation in `spec.project_id` (or focus its
    /// existing pane when already open in any tab of `spec.project_id`).
    pub(super) fn resume_session_in_project(
        &mut self,
        spec: ResumeSessionSpec<'_>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let ResumeSessionSpec {
            project_id,
            agent,
            session_id,
            cwd,
            new_tab,
        } = spec;
        if let Some(tabs) = self.tabs_by_project.get(&project_id) {
            for tab in &tabs.tabs {
                for pane in tab.layout.panes() {
                    if let Some(PaneLaunch::Agent {
                        agent: live_agent,
                        session: Some(live_session),
                        ..
                    }) = self.launches.get(&pane)
                        && live_agent == agent
                        && live_session == session_id
                    {
                        self.focus_pane_from_user(pane, cx);
                        self.focus_terminal(window, cx);
                        return;
                    }
                }
            }
        }

        let Some(project_root) = self
            .workspace
            .read(cx)
            .project(project_id)
            .map(|p| p.path.clone())
        else {
            return;
        };

        let cwd_override = normalize_cwd_override(Some(cwd), &project_root);
        let missing_subdir = cwd_override
            .as_deref()
            .is_some_and(|dir| !std::path::Path::new(dir).is_dir());
        let launch = PaneLaunch::resume_agent(agent, session_id, cwd_override);

        if self.selected != Some(project_id) {
            self.select_project(project_id, cx);
        }

        let has_active_pane = self
            .active_tab(project_id)
            .is_some_and(|tab| !tab.layout.panes().is_empty());
        if new_tab || !has_active_pane {
            self.new_tab_in(project_id, launch, cx);
        } else {
            self.split_pane_with(self.focused, SplitAxis::Horizontal, launch, cx);
        }

        if missing_subdir {
            self.toast_overlay.push(ToastItem::info(
                format!("cwd-fallback-{session_id}"),
                Some("原启动子目录已不存在".into()),
                "已在项目根目录为你尝试恢复会话。",
            ));
        }
        self.focus_terminal(window, cx);
    }

    fn handle_session_open_request(
        &mut self,
        req: SessionOpenRequest,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match req {
            SessionOpenRequest::FocusPane(pane) => {
                self.focus_pane_from_user(PaneId(pane), cx);
                self.focus_terminal(window, cx);
            }
            SessionOpenRequest::Resume {
                project_id,
                agent,
                session_id,
                cwd,
                new_tab,
            } => {
                self.resume_session_in_project(
                    ResumeSessionSpec {
                        project_id,
                        agent: &agent,
                        session_id: &session_id,
                        cwd: &cwd,
                        new_tab,
                    },
                    window,
                    cx,
                );
            }
            SessionOpenRequest::Handoff {
                project_id,
                target_agent,
                cwd,
                context_prompt,
            } => {
                let Some(project_root) = self
                    .workspace
                    .read(cx)
                    .project(project_id)
                    .map(|p| p.path.clone())
                else {
                    return;
                };
                if self.selected != Some(project_id) {
                    self.select_project(project_id, cx);
                }
                let cwd_override = normalize_cwd_override(Some(&cwd), &project_root);
                let launch = PaneLaunch::Agent {
                    agent: target_agent,
                    session: None,
                    cwd: cwd_override,
                };
                let has_active_pane = self
                    .active_tab(project_id)
                    .is_some_and(|tab| !tab.layout.panes().is_empty());
                if has_active_pane {
                    self.split_pane_with(self.focused, SplitAxis::Horizontal, launch, cx);
                } else {
                    self.new_tab_in(project_id, launch, cx);
                }
                let target_pane = self.focused.0;
                self.focus_terminal(window, cx);
                if !context_prompt.trim().is_empty() {
                    let workspace = self.workspace.clone();
                    cx.spawn(async move |_, cx| {
                        cx.background_executor()
                            .timer(Duration::from_millis(550))
                            .await;
                        workspace.read_with(cx, |ws, _| {
                            if let Some(term) = ws.terminal_handle(target_pane) {
                                term.paste(context_prompt.as_str());
                            }
                        });
                    })
                    .detach();
                }
            }
            SessionOpenRequest::NewAgentSplit { project_id, agent } => {
                if self.selected != Some(project_id) {
                    self.select_project(project_id, cx);
                }
                let launch = PaneLaunch::new_agent(agent);
                let has_active_pane = self
                    .active_tab(project_id)
                    .is_some_and(|tab| !tab.layout.panes().is_empty());
                if has_active_pane {
                    self.split_pane_with(self.focused, SplitAxis::Horizontal, launch, cx);
                } else {
                    self.new_tab_in(project_id, launch, cx);
                }
                self.focus_terminal(window, cx);
            }
            SessionOpenRequest::OpenArtifactsPanel => {
                if let Some(spec) = crate::plugins::spec(crate::plugins::artifacts::ID)
                    && self.open_plugin != Some(spec.id)
                {
                    self.toggle_plugin(spec, window, cx);
                }
            }
        }
    }
    /// Paste `text` into one pane of `project`, or into its focused pane when
    /// `pane` is `None`. An agent pane also receives Enter, because the user is
    /// handing the agent an instruction; a shell keeps the text on its command
    /// line, where Enter would run it. Without bracketed paste a shell would run
    /// each pasted line, so a shell gets the message folded onto one line.
    pub(super) fn send_text_to_pane(
        &self,
        project: i64,
        pane: Option<u64>,
        text: &str,
        cx: &mut Context<Self>,
    ) -> Result<SendOutcome, String> {
        if self.selected != Some(project) {
            return Err("请先切回该项目再发送".to_string());
        }
        let pane = match pane {
            Some(pane) => {
                let known = self
                    .tabs_by_project
                    .get(&project)
                    .and_then(ProjectTabs::active)
                    .is_some_and(|tab| tab.layout.panes().iter().any(|id| id.0 == pane));
                if !known {
                    return Err("目标窗格已关闭，请重新选择".to_string());
                }
                pane
            }
            None => {
                self.active_tab(project)
                    .map(|tab| tab.focused)
                    .unwrap_or(self.focused)
                    .0
            }
        };
        let Some(term) = self.workspace.read(cx).terminal_handle(pane) else {
            return Err("当前窗格没有运行中的终端".to_string());
        };
        let shell = self.workspace.read(cx).pane_is_shell(pane);
        if shell == Some(true) {
            term.paste(shell_prompt(text));
        } else {
            term.paste(text);
        }
        if !submits_after_paste(shell) {
            return Ok(SendOutcome::Pasted);
        }
        // A large bracketed paste can keep the TUI busy long enough to swallow
        // an Enter that arrives in the same read, so submit after it settles.
        cx.spawn(async move |_, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(120))
                .await;
            term.key(KeyInput {
                key: "enter".into(),
                key_char: Some("\r".into()),
                shift: false,
                control: false,
                alt: false,
            });
        })
        .detach();
        Ok(SendOutcome::Submitted)
    }

    /// Pace live PTY resizes on all panes while a left/right workspace panel
    /// slides open or shut, then flush the exact final column count on settle.
    pub(super) fn begin_panel_resize_defer(&mut self, cx: &mut Context<Self>) {
        self.panel_anim_gen = self.panel_anim_gen.wrapping_add(1);
        let generation = self.panel_anim_gen;
        for terminal in self.panes.values() {
            terminal.update(cx, |term, cx| term.set_panel_animating(true, cx));
        }
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(PANEL_SETTLE_FALLBACK).await;
            let _ = this.update(cx, |app, cx| {
                if app.panel_anim_gen == generation {
                    app.finish_panel_resize_defer(cx);
                    if app.open_plugin.is_none() {
                        app.plugin_views.clear();
                        app.native_registry.clear_plugins();
                    }
                }
            });
        })
        .detach();
    }

    /// End animation pacing and flush any remaining 1–2 column delta immediately.
    pub(super) fn finish_panel_resize_defer(&mut self, cx: &mut Context<Self>) {
        for terminal in self.panes.values() {
            terminal.update(cx, |term, cx| term.set_panel_animating(false, cx));
        }
    }

    /// Close the active right-hand plugin panel smoothly: keep its native view
    /// alive until `HomeShellAction::PluginCloseFinished` arrives after the
    /// slide-out animation completes.
    pub(super) fn close_plugin(&mut self, cx: &mut Context<Self>) {
        if self.open_plugin.is_none() {
            return;
        }
        self.begin_panel_resize_defer(cx);
        self.open_plugin = None;
        cx.notify();
    }

    /// Open `spec`'s panel, or close it when it is already the open one. The
    /// panel is built on first open and dropped once its close slide finishes
    /// so its refresh loop stops with it.
    pub(super) fn toggle_plugin(
        &mut self,
        spec: PluginSpec,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.open_plugin == Some(spec.id) {
            self.close_plugin(cx);
            return;
        }
        let was_closed = self.open_plugin.is_none();
        if was_closed {
            self.begin_panel_resize_defer(cx);
        }
        self.open_plugin = Some(spec.id);
        if spec.id == crate::plugins::artifacts::ID
            && let Some(project) = self.selected
        {
            self.artifact_unread.remove(&project);
        }
        self.plugin_views
            .retain(|id, _| Some(*id) == self.open_plugin);
        if let Some(existing) = self.plugin_views.get(spec.id).cloned() {
            self.native_registry.set_plugin(spec.id, existing);
        } else {
            let project = self.plugin_project(cx);
            let host = self.plugin_host(cx);
            let view = spec.create(project, host, window, cx);
            self.native_registry.set_plugin(spec.id, view.clone());
            self.plugin_views.insert(spec.id, view);
        }
        self.sync_plugin_project(cx);
        cx.notify();
    }

    /// Tell the open panel which project is selected. The panel ignores a
    /// project it is already showing.
    ///
    /// Deferred on `App` so a plugin callback into the host (dispatching an
    /// agent or revealing a pane) never re-enters `panel.update(...)` while
    /// the plugin entity is already leased on the call stack.
    pub(super) fn sync_plugin_project(&mut self, cx: &mut Context<Self>) {
        if self.open_plugin.is_none() {
            return;
        }
        if self.open_plugin == Some(crate::plugins::artifacts::ID)
            && let Some(project) = self.plugin_project(cx)
        {
            self.artifact_unread.remove(&project.id);
        }
        let home = cx.entity().downgrade();
        (**cx).defer(move |cx| {
            let Some((spec, view, project)) = home
                .read_with(cx, |app, cx| {
                    let id = app.open_plugin?;
                    let view = app.plugin_views.get(id).cloned()?;
                    let spec = crate::plugins::spec(id)?;
                    Some((spec, view, app.plugin_project(cx)))
                })
                .ok()
                .flatten()
            else {
                return;
            };
            spec.set_project(&view, project, cx);
        });
    }

    /// One title-bar entry per registered plugin; the open panel's entry stays
    /// highlighted.
    pub(super) fn render_plugin_button(&self, spec: PluginSpec, cx: &Context<Self>) -> AnyElement {
        let theme = KumuTheme::global(cx);
        let colors = &theme.colors;
        let active = self.open_plugin == Some(spec.id);
        let hovered = self.hovered_plugin_tooltip == Some(spec.id);
        let background = if active {
            colors.accent
        } else {
            colors.transparent
        };
        let hover_bg = colors.accent.opacity(0.5);
        let foreground = if active {
            colors.link
        } else {
            colors.muted_foreground
        };
        let icon = spec.icon;
        let plugin_id = spec.id;
        let plugin_title = spec.title;
        let unread = spec.id == crate::plugins::artifacts::ID
            && self
                .plugin_project(cx)
                .is_some_and(|project| self.artifact_unread.contains(&project.id));
        let mut button = div()
            .id(SharedString::from(format!("plugin-toggle-{}", spec.id)))
            .relative()
            .flex()
            .items_center()
            .justify_center()
            .w(px(24.))
            .h(px(24.))
            .rounded(px(6.))
            .cursor_pointer()
            .bg(background)
            .hover(move |style| style.bg(hover_bg))
            .on_hover(cx.listener(move |this, is_hovered: &bool, _, cx| {
                let next = if *is_hovered {
                    Some(plugin_id)
                } else if this.hovered_plugin_tooltip == Some(plugin_id) {
                    None
                } else {
                    this.hovered_plugin_tooltip
                };
                if this.hovered_plugin_tooltip != next {
                    this.hovered_plugin_tooltip = next;
                    cx.notify();
                }
            }))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |this, _, window, cx| {
                this.hovered_plugin_tooltip = None;
                this.toggle_plugin(spec.clone(), window, cx);
            }))
            .child(svg().path(icon).size(px(14.)).text_color(foreground));
        if unread && !active {
            button = button.child(
                div()
                    .absolute()
                    .top(px(3.))
                    .right(px(3.))
                    .size(px(5.))
                    .rounded(px(3.))
                    .bg(colors.link),
            );
        }

        let mut wrapper = div().relative().child(button);
        if hovered {
            wrapper = wrapper.child(
                deferred(
                    div()
                        .absolute()
                        .top(px(28.))
                        .right_0()
                        .px_2()
                        .py_1()
                        .rounded(px(theme.radius))
                        .bg(colors.popover)
                        .border_1()
                        .border_color(colors.border)
                        .shadow_md()
                        .whitespace_nowrap()
                        .text_xs()
                        .text_color(colors.popover_foreground)
                        .child(plugin_title),
                )
                .with_priority(1),
            );
        }
        wrapper.into_any_element()
    }
}

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use futures::StreamExt;
use gpui::*;

use super::KumuApp;
use super::agents::AgentEntry;
use crate::agent::launch::PaneLaunch;
use crate::app::layout::{PaneDirection, PaneId, ProjectTabs, SplitAxis};
use crate::term::KeyInput;

/// How long a control split waits for the new agent to draw its prompt before
/// the text is sent anyway. An agent TUI that needs longer than this is still
/// started; only the prompt is reported as late.
pub(super) const PROMPT_READY_TIMEOUT: Duration = Duration::from_secs(12);
/// How long the new agent's first frame is left alone after it appears, so the
/// paste does not race the TUI finishing its startup.
pub(super) const PROMPT_SETTLE: Duration = Duration::from_millis(400);

impl KumuApp {
    /// Serve the local control socket a program inside a pane uses to read its
    /// neighbours ("what is on the terminal to my right"). The accept loop
    /// forwards here so every answer comes from the thread that owns the
    /// workspace.
    pub(super) fn start_control(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (tx, mut rx) = futures::channel::mpsc::unbounded();
        cx.spawn_in(window, async move |this, cx| {
            while let Some(command) = rx.next().await {
                let _ = this.update_in(cx, |app, window, cx| {
                    app.handle_control_command(command, window, cx)
                });
            }
        })
        .detach();
        self.control_tx = Some(tx.clone());
        // The remote bridge is off unless explicitly asked for. It speaks the
        // same `Command` channel as the Unix socket, so the app keeps one
        // command table while the mobile transport is being built.
        let remote_commands = tx.clone();
        if let Ok(port) = std::env::var("KUMU_REMOTE_PORT") {
            let port = port.parse().unwrap_or(9876);
            match std::env::var("KUMU_REMOTE_TOKEN") {
                Ok(token) if !token.is_empty() => {
                    match crate::remote::start_with_bind(remote_commands, false, port, token) {
                        // Never print the token: a Finder-launched app's stderr
                        // is persisted under ~/Library/Logs.
                        Ok(handle) => {
                            eprintln!(
                                "[remote] ws://127.0.0.1:{}/ (token from KUMU_REMOTE_TOKEN)",
                                handle.port()
                            );
                            self.remote_handle = Some(handle);
                        }
                        Err(error) => eprintln!("[remote] failed to start: {error}"),
                    }
                }
                _ => eprintln!("[remote] KUMU_REMOTE_TOKEN is required; bridge not started"),
            }
        } else if crate::db::get_setting(crate::db::SETTING_REMOTE_AUTO_START).as_deref()
            == Some("1")
        {
            if let Err(message) = self.start_remote_bridge() {
                eprintln!("[remote] auto-start failed: {message}");
            } else if let Err(message) = self.sync_remote_relay() {
                eprintln!("[remote] relay auto-start failed: {message}");
            }
        }
        self.control = crate::control::start(tx);
        if self.control.is_none() {
            // The window still works; only agents lose pane control, and
            // nothing else would say so until one of them tried.
            self.toast_overlay
                .push(crate::nsh_ui::toast::ToastItem::error(
                    "control-socket",
                    "控制通道未启动：Agent 无法读取或操作窗格。详情见 ~/Library/Logs/Kumu/kumu.log。",
                ));
        }
    }

    fn handle_control_command(
        &mut self,
        command: crate::control::Command,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use crate::control::{
            Command, ControlError, MAX_SCROLL_LINES, PaneContent, ScrollDirection, ScrollResult,
            SendResult,
        };

        match command {
            Command::Panes { reply } => {
                let _ = reply.send(Ok(self.control_panes(cx)));
            }
            Command::Read {
                target,
                from,
                history,
                reply,
            } => {
                let pane = match self.control_resolve(&target, from, cx) {
                    Ok(pane) => pane,
                    Err(error) => {
                        let _ = reply.send(Err(error));
                        return;
                    }
                };
                let term = self.workspace.read(cx).terminal_for_pane(pane.0);
                let (Some(term), Some(summary)) = (term, self.control_summary(pane, cx)) else {
                    let _ = reply.send(Err(ControlError::new(
                        "paneGone",
                        format!("pane {} is not running", pane.0),
                    )));
                    return;
                };
                // A terminal whose process is gone can not read its screen: say
                // so instead of letting the read time out with no answer.
                if summary.exited {
                    let _ = reply.send(Err(ControlError::new(
                        "paneGone",
                        format!("pane {} is not running", pane.0),
                    )));
                    return;
                }
                // Reading scrollback pages the terminal's viewport, so it runs
                // there (and off both this thread and the UI).
                cx.spawn(async move |_, cx| {
                    let text = cx
                        .background_spawn(async move { term.content(history) })
                        .await;
                    let answer = match text {
                        Some(text) => Ok(PaneContent {
                            pane: summary,
                            text,
                        }),
                        None => Err(ControlError::new("timeout", "the terminal did not answer")),
                    };
                    let _ = reply.send(answer);
                })
                .detach();
            }
            Command::Scroll {
                target,
                from,
                direction,
                lines,
                col,
                row,
                reply,
            } => {
                let pane = match self.control_resolve(&target, from, cx) {
                    Ok(pane) => pane,
                    Err(error) => {
                        let _ = reply.send(Err(error));
                        return;
                    }
                };
                let term = self.workspace.read(cx).terminal_for_pane(pane.0);
                let (Some(term), Some(summary)) = (term, self.control_summary(pane, cx)) else {
                    let _ = reply.send(Err(ControlError::new(
                        "paneGone",
                        format!("pane {} is not running", pane.0),
                    )));
                    return;
                };
                if summary.exited {
                    let _ = reply.send(Err(ControlError::new(
                        "paneGone",
                        format!("pane {} is not running", pane.0),
                    )));
                    return;
                }
                let effective_lines = match lines {
                    Some(n) if (1..=MAX_SCROLL_LINES).contains(&n) => n,
                    Some(_) => {
                        let _ = reply.send(Err(ControlError::new(
                            "badRequest",
                            format!("lines must be between 1 and {MAX_SCROLL_LINES}"),
                        )));
                        return;
                    }
                    None => (summary.rows / 2).max(1),
                };
                let signed = match direction {
                    ScrollDirection::Up => -(effective_lines as isize),
                    ScrollDirection::Down => effective_lines as isize,
                };
                let before_rev = term.frame_rev();
                cx.spawn(async move |_, cx| {
                    let term_for_scroll = term.clone();
                    let outcome = cx
                        .background_spawn(async move {
                            term_for_scroll.scroll_control(signed, col, row)
                        })
                        .await;
                    let Some(outcome) = outcome else {
                        let _ = reply.send(Err(ControlError::new(
                            "timeout",
                            "the terminal did not answer",
                        )));
                        return;
                    };
                    if outcome.wait_redraw {
                        // Wait briefly for the TUI to process the wheel/arrow
                        // bytes and settle its redraw (bounded at 200ms).
                        let deadline = Instant::now() + Duration::from_millis(200);
                        let quiet = Duration::from_millis(40);
                        let mut last_rev = before_rev;
                        let mut changed_at: Option<Instant> = None;
                        while Instant::now() < deadline {
                            let rev = term.frame_rev();
                            if rev != last_rev {
                                last_rev = rev;
                                changed_at = Some(Instant::now());
                            } else if let Some(at) = changed_at
                                && at.elapsed() >= quiet
                            {
                                break;
                            }
                            cx.background_executor()
                                .timer(Duration::from_millis(10))
                                .await;
                        }
                    }
                    let _ = reply.send(Ok(ScrollResult {
                        pane: summary,
                        direction,
                        lines: effective_lines,
                        moved: outcome.moved,
                    }));
                })
                .detach();
            }
            Command::Split {
                direction,
                agent,
                from,
                prompt,
                cancelled,
                reply,
            } => self.control_split(direction, agent, from, prompt, cancelled, reply, cx),
            Command::Send {
                target,
                from,
                text,
                enter,
                allow_shell,
                reply,
            } => {
                let answer = self
                    .control_resolve(&target, from, cx)
                    .and_then(|pane| self.control_deliver(pane, &text, enter, allow_shell, cx));
                let _ = reply.send(answer.map(|pane| SendResult {
                    pane,
                    submitted: enter,
                }));
            }
            Command::Key {
                target,
                from,
                key,
                allow_shell,
                reply,
            } => {
                let answer = self.control_resolve(&target, from, cx).and_then(|pane| {
                    let input = key_input(&key)?;
                    let term = if allow_shell {
                        self.workspace.read(cx).live_terminal(pane.0)?
                    } else {
                        self.workspace.read(cx).agent_terminal(pane.0)?
                    };
                    term.key(input);
                    self.control_summary(pane, cx).ok_or_else(|| {
                        ControlError::new("paneGone", format!("pane {} is not running", pane.0))
                    })
                });
                let _ = reply.send(answer);
            }
            Command::Projects { reply } => {
                let selected = self.selected;
                let projects = self
                    .workspace
                    .read(cx)
                    .projects()
                    .iter()
                    .map(|p| crate::control::ProjectSummary {
                        id: p.id,
                        name: p.name.clone(),
                        path: p.path.clone(),
                        selected: selected == Some(p.id),
                    })
                    .collect();
                let _ = reply.send(Ok(projects));
            }
            Command::NewTerminal { project, reply } => {
                if let Some(project_id) = project
                    && self.workspace.read(cx).project(project_id).is_none()
                {
                    let _ = reply.send(Err(ControlError::new(
                        "unknownProject",
                        format!("project {project_id} does not exist"),
                    )));
                    return;
                }
                self.add_terminal(project, cx);
                cx.notify();
                let answer = self.control_summary(self.focused, cx).ok_or_else(|| {
                    ControlError::new("createFailed", "could not create a new terminal pane")
                });
                let _ = reply.send(answer);
            }
            Command::RemoveProject { project, reply } => {
                let answer = if self.workspace.read(cx).project(project).is_none() {
                    Err(ControlError::new(
                        "unknownProject",
                        format!("project {project} does not exist"),
                    ))
                } else {
                    self.delete_project(project, cx)
                        .map(|removed| crate::control::RemoveProjectResult {
                            project,
                            removed_projects: removed,
                        })
                        .map_err(|message| ControlError::new("removeFailed", message))
                };
                let _ = reply.send(answer);
            }
            Command::Attach {
                target,
                size,
                reply,
            } => {
                let resolved = self.control_resolve(&target, None, cx).and_then(|pane| {
                    let term = self.workspace.read(cx).terminal_for_pane(pane.0);
                    let (Some(term), Some(summary)) = (term, self.control_summary(pane, cx)) else {
                        return Err(ControlError::new(
                            "paneGone",
                            format!("pane {} is not running", pane.0),
                        ));
                    };
                    Ok((term, summary))
                });
                let (term, summary) = match resolved {
                    Ok(pair) => pair,
                    Err(error) => {
                        let _ = reply.send(Err(error));
                        return;
                    }
                };
                let size = size.map(|(cols, rows)| (cols.clamp(20, 300), rows.clamp(5, 120)));
                // Attach may wait briefly for a resized TUI to settle its
                // `SIGWINCH` redraw, so run it off the UI thread.
                cx.spawn(async move |_, cx| {
                    let sub = cx
                        .background_spawn(async move { term.subscribe_pty(size) })
                        .await;
                    let _ = reply.send(Ok(crate::control::AttachedPane {
                        pane: summary,
                        cols: sub.cols,
                        rows: sub.rows,
                        initial_ansi: sub.initial_ansi,
                        rx: sub.rx,
                        lease: sub.lease,
                    }));
                })
                .detach();
            }
            Command::Input {
                target,
                bytes,
                reply,
            } => {
                let answer = self.control_resolve(&target, None, cx).and_then(|pane| {
                    let term = self.workspace.read(cx).live_terminal(pane.0)?;
                    if !bytes.is_empty() {
                        term.write(bytes);
                    }
                    self.control_summary(pane, cx).ok_or_else(|| {
                        ControlError::new("paneGone", format!("pane {} is not running", pane.0))
                    })
                });
                let _ = reply.send(answer);
            }
            Command::Resize {
                target,
                cols,
                rows,
                wait_redraw,
                reply,
            } => {
                let resolved = self.control_resolve(&target, None, cx).and_then(|pane| {
                    let term = self
                        .workspace
                        .read(cx)
                        .terminal_for_pane(pane.0)
                        .ok_or_else(|| {
                            ControlError::new("paneGone", format!("pane {} is not running", pane.0))
                        })?;
                    let summary = self.control_summary(pane, cx).ok_or_else(|| {
                        ControlError::new("paneGone", format!("pane {} is not running", pane.0))
                    })?;
                    Ok((term, summary))
                });
                let (term, summary) = match resolved {
                    Ok(pair) => pair,
                    Err(error) => {
                        let _ = reply.send(Err(error));
                        return;
                    }
                };
                let (cols, rows) = (cols.clamp(20, 300), rows.clamp(5, 120));
                if wait_redraw {
                    // Waiting for a TUI's `SIGWINCH` redraw may block briefly,
                    // so run it off the UI thread just like `Command::Attach`.
                    cx.spawn(async move |_, cx| {
                        cx.background_spawn(async move {
                            term.resize_remote_and_wait(cols, rows);
                        })
                        .await;
                        let _ = reply.send(Ok(crate::control::ResizeResult {
                            pane: summary,
                            cols,
                            rows,
                        }));
                    })
                    .detach();
                } else {
                    term.resize_remote(cols, rows);
                    let _ = reply.send(Ok(crate::control::ResizeResult {
                        pane: summary,
                        cols,
                        rows,
                    }));
                }
            }
            Command::Close {
                target,
                from,
                allow_self,
                reply,
            } => {
                let answer = self.control_resolve(&target, from, cx).and_then(|pane| {
                    if !allow_self && from == Some(pane.0) {
                        return Err(ControlError::new(
                            "refuseSelf",
                            format!(
                                "refusing to close caller pane {}; pass --self to confirm",
                                pane.0
                            ),
                        ));
                    }
                    self.close_pane(pane, cx);
                    Ok(crate::control::CloseResult {
                        pane: pane.0,
                        closed: true,
                    })
                });
                let _ = reply.send(answer);
            }
            Command::Wait {
                target,
                from,
                timeout_secs,
                next,
                cancelled,
                reply,
            } => self.control_wait(target, from, timeout_secs, next, cancelled, reply, cx),
            Command::ArtifactPublished {
                from,
                project_path,
                artifact,
                reply,
            } => {
                let _ =
                    reply.send(self.control_artifact_published(from, &project_path, &artifact, cx));
            }
            Command::ArtifactOpen {
                from,
                project_path,
                artifact,
                reply,
            } => {
                let _ = reply.send(self.control_artifact_open(
                    from,
                    &project_path,
                    &artifact,
                    window,
                    cx,
                ));
            }
        }
    }

    fn control_project(&self, project_path: &str, cx: &App) -> Option<i64> {
        let target = std::fs::canonicalize(project_path)
            .unwrap_or_else(|_| std::path::PathBuf::from(project_path));
        self.workspace
            .read(cx)
            .projects()
            .iter()
            .find(|project| {
                std::fs::canonicalize(&project.path)
                    .map(|path| path == target)
                    .unwrap_or_else(|_| std::path::Path::new(&project.path) == target)
            })
            .map(|project| project.id)
    }

    fn control_artifact_published(
        &mut self,
        from: Option<u64>,
        project_path: &str,
        artifact_id: &str,
        cx: &mut Context<Self>,
    ) -> Result<crate::control::ArtifactNotifyResult, crate::control::ControlError> {
        use crate::control::{ArtifactNotifyResult, ControlError};

        if let Some(from) = from {
            self.pane_tab(PaneId(from)).ok_or_else(|| {
                ControlError::new("paneGone", format!("pane {from} is not running"))
            })?;
        }
        let project = self.control_project(project_path, cx).ok_or_else(|| {
            ControlError::new(
                "projectNotOpen",
                format!("project {project_path} is not open in Kumu"),
            )
        })?;
        if crate::artifacts::find(&crate::artifacts::store_root(), artifact_id).is_none() {
            return Err(ControlError::new(
                "artifactGone",
                format!("artifact {artifact_id} does not exist"),
            ));
        }
        let visible = self.open_plugin == Some(crate::plugins::artifacts::ID)
            && self.selected == Some(project);
        if visible {
            if let Some(view) = self
                .plugin_views
                .get(crate::plugins::artifacts::ID)
                .cloned()
                && let Ok(panel) = view.downcast::<crate::plugins::artifacts::ArtifactsPanel>()
            {
                panel.update(cx, |panel, cx| panel.refresh_now(cx));
            }
        } else {
            self.artifact_unread.insert(project);
        }
        // The sessions drawer shows a per-conversation artifact count, which
        // only a rescan can refresh. Deferred so the panel's host queries do
        // not read this app while this handler holds it.
        let sessions = self.plugin_views.get(crate::plugins::sessions::ID).cloned();
        if let Some(view) = sessions
            && let Ok(panel) = view.downcast::<crate::plugins::sessions::SessionsPanel>()
        {
            (**cx).defer(move |cx| {
                panel.update(cx, |panel, cx| panel.artifacts_changed(cx));
            });
        }
        cx.notify();
        Ok(ArtifactNotifyResult::default())
    }

    fn control_artifact_open(
        &mut self,
        from: Option<u64>,
        project_path: &str,
        artifact_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<crate::control::ArtifactNotifyResult, crate::control::ControlError> {
        use crate::control::{ArtifactNotifyResult, ControlError};

        if let Some(from) = from {
            self.pane_tab(PaneId(from)).ok_or_else(|| {
                ControlError::new("paneGone", format!("pane {from} is not running"))
            })?;
        }
        let project = self.control_project(project_path, cx).ok_or_else(|| {
            ControlError::new(
                "projectNotOpen",
                format!("project {project_path} is not open in Kumu"),
            )
        })?;
        if self.selected != Some(project) {
            self.select_project(project, cx);
        }
        let Some(artifact) = crate::artifacts::find(&crate::artifacts::store_root(), artifact_id)
        else {
            return Err(ControlError::new(
                "artifactGone",
                format!("artifact {artifact_id} does not exist"),
            ));
        };
        let home = cx.entity().downgrade();
        let on_close: std::rc::Rc<crate::plugins::artifacts::CloseFn> =
            std::rc::Rc::new(move |window, cx| {
                let _ = home.update(cx, |app, cx| {
                    app.active_sheet = None;
                    app.focus_terminal(window, cx);
                    cx.notify();
                });
            });
        self.active_sheet = Some(crate::plugins::artifacts::reading_sheet(
            artifact, on_close, window, cx,
        ));
        self.artifact_unread.remove(&project);
        window.activate_window();
        cx.notify();
        Ok(ArtifactNotifyResult { opened: true })
    }

    /// Start an agent in a new pane beside `from` (or the focused pane). The
    /// caller keeps keyboard focus: a split requested by an agent should not
    /// move the user's typing to the pane it opened.
    #[allow(clippy::too_many_arguments)]
    fn control_split(
        &mut self,
        direction: String,
        agent: String,
        from: Option<u64>,
        prompt: Option<String>,
        cancelled: Arc<AtomicBool>,
        reply: std::sync::mpsc::Sender<
            Result<crate::control::SplitResult, crate::control::ControlError>,
        >,
        cx: &mut Context<Self>,
    ) {
        use crate::control::{ControlError, SplitResult};

        const MAX_CONTROL_PANES_PER_TAB: usize = 16;

        // An empty prompt is no prompt: the split must not wait on a paste
        // that has nothing to type.
        let prompt = prompt.filter(|prompt| !prompt.trim().is_empty());
        let Some(agent) = crate::agent::id_for(&agent) else {
            let _ = reply.send(Err(ControlError::new(
                "unknownAgent",
                format!("unknown agent '{agent}'"),
            )));
            return;
        };
        if !crate::agent::installed(agent) {
            let _ = reply.send(Err(ControlError::new(
                "agentNotInstalled",
                format!("{agent} is not installed on this Mac"),
            )));
            return;
        }
        let axis = match direction.trim().to_ascii_lowercase().as_str() {
            "right" | "horizontal" => SplitAxis::Horizontal,
            "down" | "vertical" => SplitAxis::Vertical,
            other => {
                let _ = reply.send(Err(ControlError::new(
                    "unknownDirection",
                    format!("unknown direction '{other}': Kumu splits right or down"),
                )));
                return;
            }
        };
        let parent = self.control_anchor(from);
        let Some((project, tab_index)) = self.pane_tab(parent) else {
            let _ = reply.send(Err(ControlError::new(
                "unknownPane",
                format!("pane {} is not open", parent.0),
            )));
            return;
        };
        if self.workspace.read(cx).project(project).is_none() {
            let _ = reply.send(Err(ControlError::new(
                "unknownPane",
                format!("pane {} is not open", parent.0),
            )));
            return;
        }
        let tab_panes = self
            .tabs_by_project
            .get(&project)
            .and_then(|tabs| tabs.tabs.get(tab_index))
            .map_or(0, |tab| tab.layout.panes().len());
        if tab_panes >= MAX_CONTROL_PANES_PER_TAB {
            let _ = reply.send(Err(ControlError::new(
                "tooManyPanes",
                format!("tab already has {tab_panes} panes"),
            )));
            return;
        }
        let launch = PaneLaunch::new_agent(agent);
        let is_visible_tab = self.selected == Some(project)
            && self
                .tabs_by_project
                .get(&project)
                .is_some_and(|tabs| tabs.selected == tab_index);
        let added = if is_visible_tab {
            // Keep keyboard focus where the user left it without switching
            // projects or tearing down open find bars.
            let previous_focus = self.focused;
            let before = self.focused;
            self.split_pane_with(parent, axis, launch, cx);
            let added = self.focused;
            if added == before {
                self.restore_control_focus(previous_focus, parent, cx);
                let _ = reply.send(Err(ControlError::new(
                    "splitFailed",
                    "this pane could not be split",
                )));
                return;
            }
            self.restore_control_focus(previous_focus, parent, cx);
            added
        } else {
            // Split the background tab directly without changing `self.selected`,
            // so the user's active project, open find bar, and plugins are untouched.
            let Some(added) =
                self.split_background_pane(project, tab_index, parent, axis, launch, cx)
            else {
                let _ = reply.send(Err(ControlError::new(
                    "splitFailed",
                    "this pane could not be split",
                )));
                return;
            };
            added
        };

        let Some(prompt) = prompt else {
            let answer = self.control_summary(added, cx).ok_or_else(|| {
                ControlError::new("paneGone", format!("pane {} did not start", added.0))
            });
            let _ = reply.send(answer.map(|pane| SplitResult { pane }));
            return;
        };
        // The agent's TUI has to draw its input line before the text means
        // anything to it, so wait for the first frame and let it settle.
        cx.spawn(async move |this, cx| {
            let deadline = Instant::now() + PROMPT_READY_TIMEOUT;
            loop {
                if cancelled.load(Ordering::Acquire) {
                    return;
                }
                let state = this.update(cx, |app, cx| app.control_prompt_state(added, cx));
                match state {
                    Ok(Ok(true)) => break,
                    Ok(Ok(false)) => {}
                    Ok(Err(error)) => {
                        let _ = reply.send(Err(error));
                        return;
                    }
                    Err(_) => {
                        let _ = reply
                            .send(Err(ControlError::new("unavailable", "kumu is not running")));
                        return;
                    }
                }
                if Instant::now() >= deadline {
                    let _ = reply.send(Err(ControlError::new(
                        "promptTimeout",
                        format!(
                            "pane {} started but its agent did not draw in {}s",
                            added.0,
                            PROMPT_READY_TIMEOUT.as_secs()
                        ),
                    )));
                    return;
                }
                cx.background_executor()
                    .timer(Duration::from_millis(150))
                    .await;
            }
            cx.background_executor().timer(PROMPT_SETTLE).await;
            if cancelled.load(Ordering::Acquire) {
                return;
            }
            let sent = this.update(cx, |app, cx| {
                app.control_deliver(added, &prompt, true, false, cx)
            });
            let answer = match sent {
                Ok(answer) => answer.map(|pane| SplitResult { pane }),
                Err(_) => Err(ControlError::new("unavailable", "kumu is not running")),
            };
            let _ = reply.send(answer);
        })
        .detach();
    }

    /// Block a `kumu pane wait` caller until the target agent pane reaches a
    /// terminal/attention state (`waiting`, `completed`, `failed`) or exits.
    #[allow(clippy::too_many_arguments)]
    fn control_wait(
        &mut self,
        target: crate::control::PaneTarget,
        from: Option<u64>,
        timeout_secs: u64,
        next: bool,
        cancelled: Arc<AtomicBool>,
        reply: std::sync::mpsc::Sender<
            Result<crate::control::WaitResult, crate::control::ControlError>,
        >,
        cx: &mut Context<Self>,
    ) {
        use crate::agent::AgentState;
        use crate::control::{ControlError, WaitResult};

        let pane = match self.control_resolve(&target, from, cx) {
            Ok(pane) => pane,
            Err(error) => {
                let _ = reply.send(Err(error));
                return;
            }
        };
        let is_agent = self.agent_status.contains_key(&pane)
            || matches!(self.launches.get(&pane), Some(PaneLaunch::Agent { .. }));
        if !is_agent {
            let _ = reply.send(Err(ControlError::new(
                "notAgent",
                format!("pane {} is not an agent pane", pane.0),
            )));
            return;
        }

        let is_settled = |state: Option<AgentState>| {
            matches!(
                state,
                Some(AgentState::Waiting | AgentState::Completed | AgentState::Failed)
            )
        };
        let state_label = |state: Option<AgentState>| -> String {
            state.map_or("idle", AgentState::as_str).into()
        };

        let initial_state = self.agent_status.get(&pane).and_then(|e| e.state);
        let initial_summary = self.control_summary(pane, cx);
        if !next
            && is_settled(initial_state)
            && let Some(summary) = initial_summary
        {
            let _ = reply.send(Ok(WaitResult {
                pane: summary,
                state: state_label(initial_state),
                elapsed_ms: 0,
            }));
            return;
        }

        let started = Instant::now();
        let deadline = started + Duration::from_secs(timeout_secs);
        let mut saw_transition = !next || !is_settled(initial_state);
        let mut last_summary = initial_summary;

        cx.spawn(async move |this, cx| {
            loop {
                if cancelled.load(Ordering::Acquire) {
                    return;
                }
                cx.background_executor()
                    .timer(Duration::from_millis(150))
                    .await;
                if cancelled.load(Ordering::Acquire) {
                    return;
                }

                let poll = this.update(cx, |app, cx| {
                    let summary = app.control_summary(pane, cx);
                    let agent_present = app.agent_status.contains_key(&pane)
                        || matches!(app.launches.get(&pane), Some(PaneLaunch::Agent { .. }));
                    let state = app.agent_status.get(&pane).and_then(|e| e.state);
                    (summary, agent_present, state)
                });

                match poll {
                    Ok((Some(summary), agent_present, state)) => {
                        let exited = summary.exited || !agent_present;
                        last_summary = Some(summary.clone());
                        if exited {
                            let _ = reply.send(Ok(WaitResult {
                                pane: summary,
                                state: "exited".into(),
                                elapsed_ms: started.elapsed().as_millis() as u64,
                            }));
                            return;
                        }
                        if !saw_transition && !is_settled(state) {
                            saw_transition = true;
                        }
                        if saw_transition && is_settled(state) {
                            let _ = reply.send(Ok(WaitResult {
                                pane: summary,
                                state: state_label(state),
                                elapsed_ms: started.elapsed().as_millis() as u64,
                            }));
                            return;
                        }
                    }
                    Ok((None, _, _)) => {
                        if let Some(summary) = last_summary {
                            let _ = reply.send(Ok(WaitResult {
                                pane: summary,
                                state: "exited".into(),
                                elapsed_ms: started.elapsed().as_millis() as u64,
                            }));
                        } else {
                            let _ = reply.send(Err(ControlError::new(
                                "paneGone",
                                format!("pane {} closed while waiting", pane.0),
                            )));
                        }
                        return;
                    }
                    Err(_) => {
                        let _ = reply
                            .send(Err(ControlError::new("unavailable", "kumu is not running")));
                        return;
                    }
                }

                if Instant::now() >= deadline {
                    let _ = reply.send(Err(ControlError::new(
                        "waitTimeout",
                        format!("pane {} did not finish within {}s", pane.0, timeout_secs),
                    )));
                    return;
                }
            }
        })
        .detach();
    }

    /// Split a pane inside a non-visible project/tab without disrupting the
    /// user's active view or find bar.
    fn split_background_pane(
        &mut self,
        project_id: i64,
        tab_index: usize,
        parent: PaneId,
        axis: SplitAxis,
        launch: PaneLaunch,
        cx: &mut Context<Self>,
    ) -> Option<PaneId> {
        let new_id = PaneId(self.next_pane);
        let group_id = self.next_group;
        let tab = self
            .tabs_by_project
            .get_mut(&project_id)
            .and_then(|tabs| tabs.tabs.get_mut(tab_index))?;
        if !tab.layout.split(parent, axis, new_id, group_id) {
            return None;
        }
        let made_group = tab.layout.contains_group(group_id);
        self.next_pane += 1;
        self.next_group += 1;
        if made_group {
            self.group_ratios.remove(&group_id);
        }
        if launch.is_shell() {
            self.launches.remove(&new_id);
        } else {
            self.launches.insert(new_id, launch.clone());
        }
        self.install_pane(new_id, cx);
        let started = self
            .workspace
            .update(cx, |ws, cx| ws.prestart(new_id.0, project_id, &launch, cx));
        if !started {
            return None;
        }
        self.persist_workspace(cx);
        Some(new_id)
    }

    /// Put focus back where the user left it after a control request moved it.
    /// The previous pane's own project comes back with it, so a split asked
    /// for by a background project leaves the window where the user was. When
    /// that pane is gone, the caller's pane keeps the focus instead.
    fn restore_control_focus(
        &mut self,
        previous: PaneId,
        fallback: PaneId,
        cx: &mut Context<Self>,
    ) {
        let pane =
            if self.panes.contains_key(&previous) && self.pane_project(previous, cx).is_some() {
                previous
            } else {
                fallback
            };
        self.pending_focus = Some(pane);
        self.focus_pane(pane, cx);
    }

    /// Whether a freshly started pane has drawn its own input line, or why it
    /// never will: a pane that failed to start or stopped being an agent is
    /// reported at once instead of after the ready timeout.
    pub(super) fn control_prompt_state(
        &self,
        pane: PaneId,
        cx: &Context<Self>,
    ) -> Result<bool, crate::control::ControlError> {
        use crate::control::ControlError;

        let workspace = self.workspace.read(cx);
        if !matches!(self.launches.get(&pane), Some(PaneLaunch::Agent { .. }))
            || workspace.pane_is_shell(pane.0) != Some(false)
        {
            return Err(ControlError::new(
                "notAgent",
                format!("pane {} is no longer an agent pane", pane.0),
            ));
        }
        let Some(term) = workspace.terminal_for_pane(pane.0) else {
            return Err(ControlError::new(
                "paneGone",
                format!("pane {} is not running", pane.0),
            ));
        };
        let snapshot = term.snapshot();
        if let Some(error) = &snapshot.spawn_error {
            return Err(ControlError::new(
                "paneGone",
                format!("pane {} did not start: {error}", pane.0),
            ));
        }
        if snapshot.exited {
            return Err(ControlError::new(
                "paneGone",
                format!("pane {} exited before it could draw", pane.0),
            ));
        }
        Ok(snapshot
            .cells
            .iter()
            .any(|row| row.iter().any(|cell| !cell.text.trim().is_empty())))
    }

    /// Type `text` into an agent pane, optionally pressing Enter after it. A
    /// shell pane is refused: text there would run as a command.
    fn control_deliver(
        &self,
        pane: PaneId,
        text: &str,
        enter: bool,
        allow_shell: bool,
        cx: &mut Context<Self>,
    ) -> Result<crate::control::PaneSummary, crate::control::ControlError> {
        use crate::control::ControlError;

        if text.is_empty() {
            return Err(ControlError::new("emptyText", "there is no text to type"));
        }
        let term = if allow_shell {
            self.workspace.read(cx).live_terminal(pane.0)?
        } else {
            self.workspace.read(cx).agent_terminal(pane.0)?
        };
        term.paste(text);
        if enter {
            // A bracketed paste can keep the TUI busy long enough to swallow an
            // Enter that arrives in the same read, so submit after it settles.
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
        }
        self.control_summary(pane, cx)
            .ok_or_else(|| ControlError::new("paneGone", format!("pane {} is not running", pane.0)))
    }

    /// Every pane of every tab of every project, with the facts a reader needs
    /// to pick one.
    fn control_panes(&self, cx: &Context<Self>) -> Vec<crate::control::PaneSummary> {
        let mut panes: Vec<_> = self
            .tabs_by_project
            .values()
            .flat_map(ProjectTabs::panes)
            .filter_map(|pane| self.control_summary(pane, cx))
            .collect();
        panes.sort_by_key(|pane| pane.id);
        panes
    }

    /// One pane's facts. `None` when the pane has no live process to read.
    fn control_summary(
        &self,
        pane: PaneId,
        cx: &Context<Self>,
    ) -> Option<crate::control::PaneSummary> {
        use crate::control::PaneSummary;

        let (project, tab_index) = self.pane_tab(pane)?;
        let workspace = self.workspace.read(cx);
        let term = workspace.terminal_for_pane(pane.0)?;
        let snapshot = term.snapshot();
        let tab_name = self
            .tabs_by_project
            .get(&project)
            .map(|tabs| Self::tab_name(tabs, tab_index))
            .unwrap_or_default();
        // A shell pane may have adopted an agent the user started by hand. The
        // launch map and status entry know it even though the PTY is a shell;
        // `pane send` still refuses that pane on its own.
        let agent = self
            .agent_status
            .get(&pane)
            .map(|entry| entry.agent.clone())
            .or_else(|| self.pane_agent_id(pane));
        let title = self
            .agent_status
            .get(&pane)
            .map(AgentEntry::display_title)
            .filter(|title| !title.is_empty())
            .unwrap_or_else(|| snapshot.label());
        let agent_session_id = self.pane_conversation(pane).map(|(_, session)| session);
        let entry = self.agent_status.get(&pane);
        Some(PaneSummary {
            id: pane.0,
            project,
            project_name: workspace.project(project)?.name.clone(),
            title,
            command: snapshot.command.clone(),
            cwd: snapshot.cwd.clone(),
            agent,
            focused: self.focused == pane,
            selected: self.selected == Some(project),
            project_path: workspace.project(project)?.path.clone(),
            agent_session_id,
            tab_name,
            state: entry
                .and_then(|entry| entry.state)
                .map(|state| state.as_str().to_string())
                .unwrap_or_else(|| "idle".to_string()),
            attention: entry
                .filter(|entry| entry.state == Some(crate::agent::AgentState::Waiting))
                .and_then(|entry| entry.attention)
                .map(|kind| kind.as_str().to_string()),
            unread: entry.is_some_and(|entry| entry.unseen),
            cols: snapshot
                .cells
                .first()
                .map(|row| row.len().clamp(1, u16::MAX as usize) as u16)
                .unwrap_or(80),
            rows: snapshot.rows.max(1),
            exited: snapshot.exited,
        })
    }

    /// Turn a pane id, a direction, or `focused` into a pane that exists.
    /// A direction is relative to the caller's pane when it identified itself
    /// (via `KUMU_PANE`), else to the focused one.
    fn control_resolve(
        &self,
        target: &crate::control::PaneTarget,
        from: Option<u64>,
        _cx: &Context<Self>,
    ) -> Result<PaneId, crate::control::ControlError> {
        use crate::control::{ControlError, PaneTarget};

        let name = match target {
            PaneTarget::Id(id) => {
                let pane = PaneId(*id);
                return self.control_owns(pane).then_some(pane).ok_or_else(|| {
                    ControlError::new("unknownPane", format!("pane {id} is not open"))
                });
            }
            PaneTarget::Name(name) => name.trim().to_ascii_lowercase(),
        };
        let anchor = self.control_anchor(from);
        match name.as_str() {
            "" | "focused" => Ok(self.focused),
            "current" | "self" | "me" => Ok(anchor),
            "left" | "right" | "up" | "down" => {
                let direction = match name.as_str() {
                    "left" => PaneDirection::Left,
                    "right" => PaneDirection::Right,
                    "up" => PaneDirection::Up,
                    _ => PaneDirection::Down,
                };
                let Some((project, tab_index)) = self.pane_tab(anchor) else {
                    return Err(ControlError::new(
                        "unknownPane",
                        format!("pane {} is not open", anchor.0),
                    ));
                };
                self.tabs_by_project
                    .get(&project)
                    .and_then(|tabs| tabs.tabs.get(tab_index))
                    .and_then(|tab| tab.layout.neighbor_in(anchor, direction))
                    .ok_or_else(|| {
                        ControlError::new(
                            "noPane",
                            format!("pane {} has nothing on its {name}", anchor.0),
                        )
                    })
            }
            other => Err(ControlError::new(
                "unknownTarget",
                format!("unknown target '{other}': use a pane id, left/right/up/down, or focused"),
            )),
        }
    }

    /// The pane a relative request starts from: the caller's own pane when it
    /// said which one that is, else the focused pane.
    fn control_anchor(&self, from: Option<u64>) -> PaneId {
        from.filter(|id| self.control_owns(PaneId(*id)))
            .map(PaneId)
            .unwrap_or(self.focused)
    }

    pub(super) fn control_owns(&self, pane: PaneId) -> bool {
        self.panes.contains_key(&pane)
            || self
                .tabs_by_project
                .values()
                .any(|tabs| tabs.panes().contains(&pane))
    }
}

/// Parse a `pane key` spec with the same parser the headless host and CLI use.
fn key_input(spec: &str) -> Result<KeyInput, crate::control::ControlError> {
    crate::term::parse_key_spec(spec)
        .map_err(|message| crate::control::ControlError::new("invalidKey", message))
}

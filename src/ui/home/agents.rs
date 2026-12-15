//! Live agent status tracking, title resolution, and background shell-agent watcher.

use std::collections::{HashMap, HashSet};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use crate::agent::launch::PaneLaunch;
use crate::agent::status::clean_osc_title;
use crate::agent::{AgentState, AttentionKind, StatusSignal, StatusSource};
use crate::app::Workspace;
use crate::app::layout::PaneId;
use crate::db::TitleTrust;
use crate::term::{ProgramBlockKind, ProgramState, TermNotification, TermProgramStatus};
use gpui::*;

use super::KumuApp;
use super::terminal::TerminalEvent;

const OSC7501_ALERT_DEDUPE: Duration = Duration::from_secs(2);

/// The name a pane's agent shows in the UI, for a pane whose program has not
/// set a title yet.
pub(super) fn agent_display_name(id: &str) -> Option<String> {
    crate::agent::AGENTS
        .iter()
        .find(|agent| agent.id == id)
        .map(|agent| agent.name.to_string())
}

/// A durable conversation title loaded from `agent_sessions`.
#[derive(Clone, Debug, PartialEq, Eq)]
struct StoredTitle {
    text: String,
    manual: bool,
}

/// What the sidebar, pane header and tab strip know about a live agent.
#[derive(Clone, Debug)]
pub(super) struct AgentEntry {
    /// Active state, or `None` when the agent is alive and idle/ready.
    pub(super) state: Option<AgentState>,
    /// Why a waiting agent needs attention (`permission` or `input`), cleared
    /// whenever the agent leaves `Waiting`.
    pub(super) attention: Option<AttentionKind>,
    /// Authoritative session title reported via `kumu-title:<title>`.
    pub(super) session_title: Option<String>,
    /// First prompt reported via `kumu-title:prompt:<text>`.
    pub(super) prompt_title: Option<String>,
    /// Cleaned OSC 0/2 window title (`snapshot.title`).
    pub(super) osc_title: Option<String>,
    /// Durable fallback from `agent_sessions`; a manual rename outranks live reports.
    stored_title: Option<StoredTitle>,
    /// Agent id (e.g. `"claude"`, `"opencode"`).
    pub(super) agent: String,
    /// The conversation the agent reported running here. Identity only: whether
    /// Kumu resumes it on restart is a separate decision.
    pub(super) session: Option<String>,
    /// Whether the background shell-process watcher has observed this agent's
    /// process in the pane's process tree (so it can safely prune it on exit).
    pub(super) process_tracked: bool,
    /// A status change arrived while this pane was not being looked at. The
    /// sidebar and tab markers keep it visible until the user views the pane.
    pub(super) unseen: bool,
    /// Whether OSC 7501 has reported status for this agent instance.
    pub(super) osc7501_active: bool,
    /// Last OSC 7501 transition key observed, used to fire attention on state,
    /// block-kind, or blocked-prompt changes without spamming progress ticks.
    pub(super) last_osc7501_key: Option<Osc7501AlertKey>,
    /// Whether Kumu's registered integration (extension/hook) has reported
    /// status for this agent instance.
    pub(super) integration_active: bool,
    /// Most recent OSC 7501 attention notification, for 2-second deduplication.
    pub(super) last_osc7501_alert: Option<(Instant, TermNotification)>,
}

/// Transition key for OSC 7501 attention notifications.
///
/// Tracks `state`, `kind`, and (for `Blocked`) `(title, message)` so moving
/// from `Blocked(Permission)` to `Blocked(Question)` or a new approval prompt
/// raises a fresh alert, while progress-only ticks on the same prompt do not.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Osc7501AlertKey {
    state: ProgramState,
    kind: Option<ProgramBlockKind>,
    prompt_detail: Option<(String, String)>,
}

impl Osc7501AlertKey {
    fn from_status(status: &TermProgramStatus) -> Self {
        let prompt_detail = (status.state == ProgramState::Blocked)
            .then(|| (status.title.clone(), status.message.clone()));
        Self {
            state: status.state,
            kind: (status.state == ProgramState::Blocked)
                .then_some(status.kind)
                .flatten(),
            prompt_detail,
        }
    }
}

/// Resolve which known agent an OSC 7501 status report belongs to.
///
/// - When `reported_app` is non-empty, it must match a known agent via
///   [`crate::agent::id_for`] so nested tools (`cargo`, `terraform`, `brew`)
///   never corrupt agent status.
/// - A pane explicitly launched as an agent (`launched = Some(L)`) never
///   switches to a different agent from a nested OSC 7501 report.
/// - A shell pane with an already-active agent (`existing_active = true`) does
///   not switch agents mid-turn from a nested OSC 7501 report; exit or
///   `reconcile_shell_agents` resets the pane first.
fn resolve_program_status_agent(
    launched: Option<&str>,
    existing: Option<&str>,
    existing_active: bool,
    reported_app: &str,
) -> Option<String> {
    if !reported_app.is_empty() {
        let matched = crate::agent::id_for(reported_app)?;
        if let Some(launched) = launched {
            return (launched == matched).then(|| matched.to_string());
        }
        if existing_active && existing.is_some_and(|current| current != matched) {
            return None;
        }
        return Some(matched.to_string());
    }
    launched.or(existing).map(str::to_string)
}

/// Whether an OSC 7501 `Clear` should remove an untracked shell pane entry so
/// agents invisible to the local process watcher (e.g. over SSH/tmux/wrappers)
/// do not stay pinned as idle entries in the sidebar after exit.
fn should_remove_shell_entry_on_clear(
    is_shell: bool,
    is_launched_agent: bool,
    process_tracked: bool,
) -> bool {
    is_shell && !is_launched_agent && !process_tracked
}

/// Log an unrecognized OSC 7501 `app` on an explicitly launched agent pane once
/// per unique `(launched_agent, app)` pair to help diagnose renamed CLIs or
/// custom `app` configs (such as Pi's `piConfigName`) without flooding logs.
fn log_unknown_osc7501_app(launched: &str, app: &str) {
    static SEEN: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
    let seen = SEEN.get_or_init(|| Mutex::new(HashSet::new()));
    let mut guard = seen.lock().unwrap_or_else(|e| e.into_inner());
    let key = format!("{launched}:{app}");
    if guard.len() < 64 && guard.insert(key) {
        eprintln!(
            "[agent] ignoring OSC 7501 report with unrecognized app {app:?} on {launched:?} pane"
        );
    }
}

/// Whether an OSC 7501 report establishes OSC 7501 authority for the pane.
///
/// `Clear` reports and anonymous reports without an `app` must not claim
/// authority over a pane's Hooks (for example, a nested tool emitting
/// `state=clear` inside a Cursor CLI pane).
fn should_activate_osc7501(status: &TermProgramStatus) -> bool {
    status.state != ProgramState::Clear && !status.app.is_empty()
}

/// Single-source-of-truth authority check per agent capability:
/// - In-process extension agents (`opencode`, `pi`, `omp`): Integration > OSC 7501.
/// - External hook agents (`codex`, `claude`, `agy`, `grok`, etc.): OSC 7501 > Hooks.
fn accepts_status(
    agent_id: &str,
    source: StatusSource,
    osc7501_active: bool,
    integration_active: bool,
) -> bool {
    if crate::agent::prefers_integration_status(agent_id) {
        match source {
            StatusSource::Integration => true,
            StatusSource::Osc7501 => !integration_active,
        }
    } else {
        match source {
            StatusSource::Osc7501 => true,
            StatusSource::Integration => !osc7501_active,
        }
    }
}

/// Suppress duplicate legacy Hook OSC 777 text alerts once OSC 7501 is
/// authoritative for a hook-based agent on the same pane, while leaving
/// unrelated custom OSC 777 notifications untouched.
fn should_suppress_hook_attention(
    agent_id: &str,
    osc7501_active: bool,
    notification: &TermNotification,
) -> bool {
    osc7501_active
        && !crate::agent::prefers_integration_status(agent_id)
        && crate::agent::id_for(&notification.title) == Some(agent_id)
        && crate::agent::integration::is_hook_notification_body(&notification.body)
}

fn should_alert_osc7501(previous: Option<&Osc7501AlertKey>, current: &Osc7501AlertKey) -> bool {
    previous != Some(current)
}

fn osc7501_status_signal(state: ProgramState, kind: Option<ProgramBlockKind>) -> StatusSignal {
    match state {
        ProgramState::Working => StatusSignal::Active(AgentState::Running),
        ProgramState::Blocked => match kind {
            Some(ProgramBlockKind::Permission) => StatusSignal::Waiting(AttentionKind::Permission),
            // Protocol v1 has no separate `auth` attention kind; fold auth
            // prompts into `input` alongside interactive questions.
            Some(ProgramBlockKind::Question | ProgramBlockKind::Auth) => {
                StatusSignal::Waiting(AttentionKind::Input)
            }
            None => StatusSignal::Active(AgentState::Waiting),
        },
        ProgramState::Done => StatusSignal::Active(AgentState::Completed),
        ProgramState::Error => StatusSignal::Active(AgentState::Failed),
        ProgramState::Idle | ProgramState::Clear => StatusSignal::Idle,
    }
}

fn osc7501_attention_notification(
    agent_id: &str,
    status: &TermProgramStatus,
) -> Option<TermNotification> {
    let default_body = match (status.state, status.kind) {
        (ProgramState::Blocked, Some(ProgramBlockKind::Permission)) => "需要你确认操作权限",
        (ProgramState::Blocked, Some(ProgramBlockKind::Question)) => "需要你输入、确认或选择",
        (ProgramState::Blocked, Some(ProgramBlockKind::Auth)) => "需要你完成认证",
        (ProgramState::Blocked, None) => "需要你的输入或确认",
        (ProgramState::Done, _) => "本轮任务已结束",
        (ProgramState::Error, _) => "任务执行失败",
        (ProgramState::Idle | ProgramState::Working | ProgramState::Clear, _) => return None,
    };
    let display = agent_display_name(agent_id).unwrap_or_else(|| agent_id.to_string());
    let title = if !status.title.is_empty()
        && !status.title.eq_ignore_ascii_case(&display)
        && !status.title.eq_ignore_ascii_case(agent_id)
    {
        format!("{display} · {}", status.title)
    } else {
        display
    };
    let body = if !status.message.is_empty() {
        status.message.clone()
    } else {
        default_body.to_string()
    };
    Some(TermNotification { title, body })
}

/// Decide whether a status transition leaves the pane needing the user's
/// attention. `existing` is kept for a repeated signal so a marker the user
/// already acknowledged does not come back, and a non-actionable state (idle,
/// running) clears it.
fn unseen_after_status(
    existing: bool,
    previous: Option<AgentState>,
    current: Option<AgentState>,
    attended: bool,
) -> bool {
    match current {
        Some(AgentState::Waiting | AgentState::Completed | AgentState::Failed) => {
            if previous == current {
                existing
            } else {
                !attended
            }
        }
        None | Some(AgentState::Running) => false,
    }
}

impl AgentEntry {
    pub(super) fn idle(agent: String) -> Self {
        Self {
            state: None,
            attention: None,
            session_title: None,
            prompt_title: None,
            osc_title: None,
            stored_title: None,
            agent,
            session: None,
            process_tracked: false,
            unseen: false,
            osc7501_active: false,
            last_osc7501_key: None,
            integration_active: false,
            last_osc7501_alert: None,
        }
    }

    /// Reset transient status, titles, and authority flags when a different
    /// agent takes over the same shell pane.
    ///
    /// Keeps `process_tracked` untouched: it tracks whether the shell process
    /// watcher has observed a child agent on this pane, which is orthogonal to
    /// agent identity updates from `Session` or OSC status events.
    pub(super) fn switch_agent(&mut self, agent: String) {
        self.agent = agent;
        self.session = None;
        self.clear_session_titles();
        self.state = None;
        self.attention = None;
        self.unseen = false;
        self.osc7501_active = false;
        self.last_osc7501_key = None;
        self.integration_active = false;
        self.last_osc7501_alert = None;
    }

    /// Apply a non-`Exited` status signal to this entry, keeping `attention`
    /// populated only while the agent is in `Waiting`.
    pub(super) fn apply_status_signal(&mut self, signal: StatusSignal) {
        match signal {
            StatusSignal::Active(state) => {
                self.state = Some(state);
                self.attention = None;
            }
            StatusSignal::Waiting(kind) => {
                self.state = Some(AgentState::Waiting);
                self.attention = Some(kind);
            }
            StatusSignal::Resume => {
                if self.state == Some(AgentState::Waiting) {
                    self.state = Some(AgentState::Running);
                    self.attention = None;
                }
            }
            StatusSignal::Idle => {
                self.state = None;
                self.attention = None;
            }
            StatusSignal::Exited => unreachable!(),
        }
    }

    pub(super) fn clear_session_titles(&mut self) {
        self.session_title = None;
        self.prompt_title = None;
        self.osc_title = None;
        self.stored_title = None;
    }

    /// manual rename > live session title > live OSC title > durable title
    /// > first prompt fallback > agent name.
    pub(super) fn display_title(&self) -> String {
        if let Some(title) = self.stored_title.as_ref().filter(|title| title.manual) {
            return title.text.clone();
        }
        self.session_title
            .as_deref()
            .or(self.osc_title.as_deref())
            .or(self.stored_title.as_ref().map(|title| title.text.as_str()))
            .or(self.prompt_title.as_deref())
            .map(str::to_string)
            .or_else(|| agent_display_name(&self.agent))
            .unwrap_or_else(|| self.agent.clone())
    }

    pub(super) fn set_stored_title(&mut self, title: &str, manual: bool) {
        let text = title.trim();
        self.stored_title = (!text.is_empty()).then(|| StoredTitle {
            text: text.to_string(),
            manual,
        });
    }

    /// Live title to persist into `agent_sessions`, with how much trust it
    /// carries against an existing automatic title.
    pub(super) fn persisted_title(&self) -> Option<(&str, TitleTrust)> {
        if let Some(title) = self
            .session_title
            .as_deref()
            .filter(|title| !title.trim().is_empty())
        {
            return Some((title, TitleTrust::High));
        }
        if let Some(title) = self
            .osc_title
            .as_deref()
            .filter(|title| !title.trim().is_empty())
        {
            return Some((title, TitleTrust::High));
        }
        self.prompt_title
            .as_deref()
            .filter(|title| !title.trim().is_empty())
            .map(|title| (title, TitleTrust::Fallback))
    }
}

/// Keep the last valid OSC title when an agent briefly sets a generic or
/// degraded window title; session/agent changes clear it explicitly instead.
fn next_osc_title(current: Option<&str>, raw: &str, agent: &str) -> Option<String> {
    clean_osc_title(raw, agent).or_else(|| current.map(str::to_string))
}

/// The conversation behind a pane's agent entry, or the one it was launched with.
fn conversation(
    entry: Option<&AgentEntry>,
    launch: Option<&PaneLaunch>,
) -> Option<(String, String)> {
    if let Some(entry) = entry
        && let Some(session) = entry.session.as_deref()
    {
        return Some((entry.agent.clone(), session.to_string()));
    }
    let PaneLaunch::Agent {
        agent,
        session: Some(session),
        ..
    } = launch?
    else {
        return None;
    };
    Some((agent.clone(), session.clone()))
}

fn apply_session_rename_to(
    entries: &mut HashMap<PaneId, AgentEntry>,
    launches: &HashMap<PaneId, PaneLaunch>,
    agent: &str,
    session: &str,
    title: &str,
    manual: bool,
) {
    for (pane, entry) in entries {
        if conversation(Some(entry), launches.get(pane))
            .is_some_and(|(a, s)| a == agent && s == session)
        {
            entry.set_stored_title(title, manual);
        }
    }
}

impl KumuApp {
    pub(super) fn on_terminal_event(
        &mut self,
        pane: PaneId,
        ev: &TerminalEvent,
        cx: &mut Context<Self>,
    ) {
        match ev {
            TerminalEvent::Activated => self.focus_pane_from_user(pane, cx),
            TerminalEvent::Interacted => {
                if self.acknowledge_pane(pane, cx) {
                    cx.notify();
                }
            }
            TerminalEvent::ChromeChanged => cx.notify(),
            TerminalEvent::ContextMenu { position } => {
                self.open_terminal_context_menu(pane, *position, cx);
            }
        }
    }

    /// The agent id a pane was launched with, or `None` for a shell.
    pub(super) fn pane_agent_id(&self, pane: PaneId) -> Option<String> {
        match self.launches.get(&pane) {
            Some(PaneLaunch::Agent { agent, .. }) => Some(agent.clone()),
            _ => None,
        }
    }

    /// Ensure an `AgentEntry` exists for `pane`, seeding its OSC 0/2 title if
    /// the terminal already set one.
    fn ensure_agent_entry(
        &mut self,
        pane: PaneId,
        reported_agent: &str,
        cx: &Context<Self>,
    ) -> &mut AgentEntry {
        let launched = self.pane_agent_id(pane);
        let agent = crate::agent::id_for(reported_agent)
            .map(str::to_string)
            .or(launched)
            .unwrap_or_else(|| reported_agent.to_string());
        let osc_title = self
            .workspace
            .read(cx)
            .pane_title(pane.0)
            .and_then(|title| clean_osc_title(&title, &agent));
        let entry = self.agent_status.entry(pane).or_insert_with(|| {
            let mut entry = AgentEntry::idle(agent.clone());
            entry.osc_title = osc_title;
            entry
        });
        if !agent.is_empty() && entry.agent != agent {
            entry.switch_agent(agent);
        }
        entry
    }

    /// Whether an OSC 777 text notification for `pane` is a duplicate legacy
    /// Hook alert already covered by OSC 7501.
    pub(super) fn suppresses_attention(
        &self,
        pane: PaneId,
        notification: &TermNotification,
    ) -> bool {
        self.agent_status.get(&pane).is_some_and(|entry| {
            should_suppress_hook_attention(&entry.agent, entry.osc7501_active, notification)
        })
    }

    /// Record a status signal an agent reported on its silent OSC 777 channel.
    pub(super) fn note_agent_status(
        &mut self,
        pane: PaneId,
        project: i64,
        agent: &str,
        signal: StatusSignal,
        cx: &mut Context<Self>,
    ) {
        // A stale process must not write into a pane that now belongs to
        // another project.
        if self.pane_tab(pane).map(|(owner, _)| owner) != Some(project) {
            return;
        }
        if signal == StatusSignal::Exited {
            if self.workspace.read(cx).pane_is_shell(pane.0) == Some(true)
                && self.agent_status.remove(&pane).is_some()
            {
                self.workspace
                    .read(cx)
                    .reset_terminal_program_status(pane.0);
                self.sync_pane_agent_status(pane, cx);
                cx.notify();
            }
            return;
        }
        let resolved_agent = crate::agent::id_for(agent)
            .map(str::to_string)
            .or_else(|| self.pane_agent_id(pane))
            .unwrap_or_else(|| agent.to_string());
        if let Some(existing) = self.agent_status.get(&pane)
            && (resolved_agent.is_empty() || existing.agent == resolved_agent)
            && !accepts_status(
                &existing.agent,
                StatusSource::Integration,
                existing.osc7501_active,
                existing.integration_active,
            )
        {
            return;
        }
        // Whether the user is looking at this pane decides whether the status
        // becomes an unseen marker. Read it before borrowing the entry.
        let attended = self.pane_is_attended(pane);
        let entry = self.ensure_agent_entry(pane, agent, cx);
        entry.integration_active = true;
        let previous = entry.state;
        entry.apply_status_signal(signal);
        entry.unseen = unseen_after_status(entry.unseen, previous, entry.state, attended);
        self.touch_persisted_session(pane, project, cx);
        self.sync_pane_agent_status(pane, cx);
        self.sync_open_plugin_live(cx);
        cx.notify();
    }

    /// Record an aggregated OSC 7501 program status report for `pane`.
    pub(super) fn note_program_status(
        &mut self,
        terminal: u64,
        pane: PaneId,
        project: i64,
        status: &TermProgramStatus,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.pane_tab(pane).map(|(owner, _)| owner) != Some(project) {
            return;
        }
        let launched = self.pane_agent_id(pane);
        let existing_info = self.agent_status.get(&pane).map(|entry| {
            (
                entry.agent.as_str(),
                entry.state.is_some() || entry.osc7501_active || entry.integration_active,
            )
        });
        let Some(agent_id) = resolve_program_status_agent(
            launched.as_deref(),
            existing_info.map(|(agent, _)| agent),
            existing_info.is_some_and(|(_, active)| active),
            &status.app,
        ) else {
            if let Some(launched_agent) = launched.as_deref()
                && !status.app.is_empty()
                && crate::agent::id_for(&status.app).is_none()
            {
                log_unknown_osc7501_app(launched_agent, &status.app);
            }
            return;
        };
        if status.state == ProgramState::Clear {
            let Some(existing) = self
                .agent_status
                .get(&pane)
                .filter(|entry| entry.agent == agent_id && entry.osc7501_active)
            else {
                return;
            };
            let is_shell = self.workspace.read(cx).pane_is_shell(pane.0) == Some(true);
            if should_remove_shell_entry_on_clear(
                is_shell,
                launched.is_some(),
                existing.process_tracked,
            ) {
                self.agent_status.remove(&pane);
                self.workspace
                    .read(cx)
                    .reset_terminal_program_status(pane.0);
                self.sync_pane_agent_status(pane, cx);
                cx.notify();
                return;
            }
        }
        if let Some(existing) = self.agent_status.get(&pane)
            && existing.agent == agent_id
            && !accepts_status(
                &agent_id,
                StatusSource::Osc7501,
                existing.osc7501_active,
                existing.integration_active,
            )
        {
            return;
        }
        let attended = self.pane_is_attended(pane);
        let entry = self.ensure_agent_entry(pane, &agent_id, cx);
        if should_activate_osc7501(status) {
            entry.osc7501_active = true;
        }
        let next_key = Osc7501AlertKey::from_status(status);
        let should_alert = should_alert_osc7501(entry.last_osc7501_key.as_ref(), &next_key);
        entry.last_osc7501_key = Some(next_key);

        let signal = osc7501_status_signal(status.state, status.kind);
        let previous = entry.state;
        entry.apply_status_signal(signal);
        entry.unseen = unseen_after_status(entry.unseen, previous, entry.state, attended);

        let alert = if should_alert {
            osc7501_attention_notification(&agent_id, status).and_then(|notification| {
                let now = Instant::now();
                let duplicate =
                    entry
                        .last_osc7501_alert
                        .as_ref()
                        .is_some_and(|(last, previous_alert)| {
                            now.duration_since(*last) < OSC7501_ALERT_DEDUPE
                                && previous_alert == &notification
                        });
                if duplicate {
                    None
                } else {
                    entry.last_osc7501_alert = Some((now, notification.clone()));
                    Some(notification)
                }
            })
        } else {
            None
        };

        self.touch_persisted_session(pane, project, cx);
        self.sync_pane_agent_status(pane, cx);
        if let Some(notification) = alert {
            self.raise_attention(terminal, project, &notification, window, cx);
        }
        cx.notify();
    }

    /// Record a session or first-prompt title reported on `kumu-title:`.
    pub(super) fn note_agent_title(
        &mut self,
        pane: PaneId,
        project: i64,
        agent: &str,
        title: &str,
        is_prompt: bool,
        cx: &mut Context<Self>,
    ) {
        if self.pane_tab(pane).map(|(owner, _)| owner) != Some(project) {
            return;
        }
        let entry = self.ensure_agent_entry(pane, agent, cx);
        if !is_prompt {
            entry.session_title = Some(title.to_string());
        } else if entry.prompt_title.is_none() {
            entry.prompt_title = Some(title.to_string());
        }
        self.sync_persisted_session_title(pane, project, cx);
        self.sync_open_plugin_live(cx);
        cx.notify();
    }

    /// Keep a live agent's OSC 0/2 fallback title up to date when the terminal
    /// changes its window title.
    pub(super) fn note_pane_title(
        &mut self,
        pane: PaneId,
        project: i64,
        title: &str,
        cx: &mut Context<Self>,
    ) {
        if self.pane_tab(pane).map(|(owner, _)| owner) != Some(project) {
            return;
        }
        let Some(entry) = self.agent_status.get_mut(&pane) else {
            return;
        };
        let next = next_osc_title(entry.osc_title.as_deref(), title, &entry.agent);
        if next != entry.osc_title {
            entry.osc_title = next;
            self.sync_persisted_session_title(pane, project, cx);
            self.sync_open_plugin_live(cx);
            cx.notify();
        }
    }

    /// The conversation a pane is running: the agent and session its own process
    /// last reported, falling back to the spec Kumu launched it with.
    ///
    /// A report is identity, not a promise to resume it. `session_launch` refuses
    /// to adopt a shell pane when auto-resume is off, and the pane's conversation
    /// should still be known while it runs: artifacts bind to it, `pane_*` calls
    /// resolve to it, and the sidebar names it.
    pub(super) fn pane_conversation(&self, pane: PaneId) -> Option<(String, String)> {
        conversation(self.agent_status.get(&pane), self.launches.get(&pane))
    }

    fn sync_persisted_session_title(&self, pane: PaneId, project: i64, cx: &Context<Self>) {
        let Some((agent, session_id)) = self.pane_conversation(pane) else {
            return;
        };
        let Some((title, trust)) = self
            .agent_status
            .get(&pane)
            .and_then(AgentEntry::persisted_title)
        else {
            return;
        };
        self.workspace.read(cx).update_agent_session_auto_title(
            project,
            &agent,
            &session_id,
            title,
            trust,
        );
    }

    pub(super) fn apply_session_rename(
        &mut self,
        agent: &str,
        session: &str,
        title: &str,
        manual: bool,
    ) {
        apply_session_rename_to(
            &mut self.agent_status,
            &self.launches,
            agent,
            session,
            title,
            manual,
        );
    }

    fn touch_persisted_session(&mut self, pane: PaneId, project: i64, cx: &Context<Self>) {
        let Some((agent, session_id)) = self.pane_conversation(pane) else {
            return;
        };
        let key = (project, agent.clone(), session_id.clone());
        let now = Instant::now();
        if self
            .last_session_touch
            .get(&key)
            .is_some_and(|prev| now.duration_since(*prev) < Duration::from_secs(30))
        {
            return;
        }
        self.last_session_touch.insert(key, now);
        self.workspace
            .read(cx)
            .touch_agent_session(project, &agent, &session_id);
    }

    /// Whether the user can actually see this pane right now: the window has
    /// focus, no full-window overlay covers it, its tab is selected, it is not
    /// hidden behind a zoomed sibling, and it holds keyboard focus.
    fn pane_is_attended(&self, pane: PaneId) -> bool {
        self.window_active
            && self.active_sheet.is_none()
            && self.active_dialog.is_none()
            && self.active_palette.is_none()
            && self.active_agent_picker.is_none()
            && self.active_onboarding.is_none()
            && self.pane_is_visible(pane)
            && self
                .active_zoomed_pane()
                .is_none_or(|zoomed| zoomed == pane)
            && self.focused == pane
    }

    /// Clear the unseen marker for a pane whose contents are now on screen.
    /// Returns whether a marker was actually cleared.
    pub(super) fn acknowledge_pane(&mut self, pane: PaneId, cx: &mut Context<Self>) -> bool {
        let Some(entry) = self.agent_status.get_mut(&pane) else {
            return false;
        };
        if !entry.unseen {
            return false;
        }
        entry.unseen = false;
        self.sync_pane_agent_status(pane, cx);
        self.sync_open_plugin_live(cx);
        true
    }

    /// Push the active state the pane's header should draw (`None` for idle
    /// agents and plain shells).
    pub(super) fn sync_pane_agent_status(&self, pane: PaneId, cx: &mut Context<Self>) {
        let (state, unseen) = self
            .agent_status
            .get(&pane)
            .map_or((None, false), |entry| (entry.state, entry.unseen));
        if let Some(view) = self.panes.get(&pane) {
            view.update(cx, |view, cx| view.set_agent_status(state, unseen, cx));
        }
    }

    /// Periodically inspect live shell panes on a background thread so manually
    /// launched agents appear immediately (even before the first prompt) and
    /// leave the sidebar when their process exits back to the shell.
    ///
    /// The `ps` snapshot only runs while the window is focused: an agent can
    /// only be typed into a focused pane, and a background app must not spawn
    /// a process snapshot every two seconds for parked shells.
    pub(super) fn start_shell_agent_watcher(&self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(std::time::Duration::from_secs(2))
                    .await;
                let Ok((shells, active)) = this.update(cx, |app, cx| {
                    (app.workspace.read(cx).live_shell_panes(), app.window_active)
                }) else {
                    break;
                };
                if !active || shells.is_empty() {
                    continue;
                }
                let detected = cx
                    .background_executor()
                    .spawn(async move { Workspace::detect_shell_agents(&shells) })
                    .await;
                let Some(detected) = detected else {
                    continue;
                };
                if this
                    .update(cx, |app, cx| app.reconcile_shell_agents(detected, cx))
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
    }

    fn reconcile_shell_agents(
        &mut self,
        detected: Vec<(u64, Option<String>)>,
        cx: &mut Context<Self>,
    ) {
        let mut changed = false;
        let mut removed_panes = Vec::new();
        let mut switched_panes = Vec::new();
        for (pane_raw, detected_agent) in detected {
            let pane = PaneId(pane_raw);
            if self.workspace.read(cx).pane_is_shell(pane_raw) != Some(true) {
                continue;
            }
            match detected_agent {
                Some(agent) => {
                    let osc_title = self
                        .workspace
                        .read(cx)
                        .pane_title(pane_raw)
                        .and_then(|title| clean_osc_title(&title, &agent));
                    if let Some(entry) = self.agent_status.get_mut(&pane) {
                        if entry.agent != agent {
                            entry.switch_agent(agent);
                            entry.osc_title = osc_title;
                            switched_panes.push(pane);
                            changed = true;
                        }
                        entry.process_tracked = true;
                    } else {
                        let mut entry = AgentEntry::idle(agent);
                        entry.osc_title = osc_title;
                        entry.process_tracked = true;
                        self.agent_status.insert(pane, entry);
                        changed = true;
                    }
                }
                None => {
                    if self
                        .agent_status
                        .get(&pane)
                        .is_some_and(|entry| entry.process_tracked)
                    {
                        self.agent_status.remove(&pane);
                        removed_panes.push(pane);
                        changed = true;
                    }
                }
            }
        }
        if !switched_panes.is_empty() {
            let workspace = self.workspace.read(cx);
            for pane in &switched_panes {
                workspace.reset_terminal_program_status(pane.0);
            }
            for pane in switched_panes {
                self.sync_pane_agent_status(pane, cx);
            }
        }
        if !removed_panes.is_empty() {
            let workspace = self.workspace.read(cx);
            for pane in &removed_panes {
                workspace.reset_terminal_program_status(pane.0);
            }
            for pane in removed_panes {
                self.sync_pane_agent_status(pane, cx);
            }
        }
        if changed {
            self.sync_open_plugin_live(cx);
            cx.notify();
        }
    }
}

#[cfg(test)]
#[path = "agents_formal_verify.rs"]
mod formal_verify;

#[cfg(test)]
mod tests {
    use super::{
        AgentEntry, Osc7501AlertKey, accepts_status, apply_session_rename_to, conversation,
        next_osc_title, osc7501_attention_notification, osc7501_status_signal,
        resolve_program_status_agent, should_alert_osc7501, should_suppress_hook_attention,
        unseen_after_status,
    };
    use crate::agent::launch::PaneLaunch;
    use crate::agent::{AgentState, AttentionKind, StatusSignal, StatusSource};
    use crate::app::layout::PaneId;
    use crate::db::TitleTrust;
    use crate::term::{ProgramBlockKind, ProgramState, TermNotification, TermProgramStatus};
    use std::collections::HashMap;

    #[test]
    fn osc7501_filters_non_agent_commands_and_prevents_cross_agent_hijacking() {
        // Explicit non-agent app is ignored even inside an agent pane or tracked shell.
        assert_eq!(
            resolve_program_status_agent(Some("claude"), Some("claude"), true, "cargo"),
            None
        );
        assert_eq!(
            resolve_program_status_agent(None, None, false, "terraform"),
            None
        );
        // Plain shell with empty app is ignored.
        assert_eq!(resolve_program_status_agent(None, None, false, ""), None);

        // A launched agent pane never switches to a different agent from a nested app.
        assert_eq!(
            resolve_program_status_agent(Some("codex"), Some("codex"), true, "claude-code"),
            None
        );
        // An active agent in a shell pane is not hijacked mid-turn by a nested agent.
        assert_eq!(
            resolve_program_status_agent(None, Some("codex"), true, "claude-code"),
            None
        );
        // Once the shell entry is idle/inactive, a newly launched agent can adopt it.
        assert_eq!(
            resolve_program_status_agent(None, Some("codex"), false, "claude-code").as_deref(),
            Some("claude")
        );

        // Known agent app works in a plain shell pane before the process watcher runs.
        assert_eq!(
            resolve_program_status_agent(None, None, false, "antigravity").as_deref(),
            Some("agy")
        );
        // Empty app falls back to pane launch or process-watcher entry.
        assert_eq!(
            resolve_program_status_agent(Some("codex"), None, false, "").as_deref(),
            Some("codex")
        );
        assert_eq!(
            resolve_program_status_agent(None, Some("claude"), false, "").as_deref(),
            Some("claude")
        );
    }

    #[test]
    fn authority_rules_split_extension_agents_and_hook_agents() {
        // Hook-based agents (codex/claude/agy/grok): OSC 7501 > Hooks.
        assert!(accepts_status("codex", StatusSource::Osc7501, false, true));
        assert!(!accepts_status(
            "codex",
            StatusSource::Integration,
            true,
            false
        ));
        assert!(accepts_status(
            "codex",
            StatusSource::Integration,
            false,
            false
        ));

        let hook_done = TermNotification {
            title: "codex".into(),
            body: "本轮任务已结束".into(),
        };
        let hook_perm = TermNotification {
            title: "antigravity".into(),
            body: "需要你确认操作权限".into(),
        };
        let custom_note = TermNotification {
            title: "codex".into(),
            body: "Deploy preview ready at https://example.com".into(),
        };
        let other_tool = TermNotification {
            title: "other-tool".into(),
            body: "本轮任务已结束".into(),
        };
        assert!(should_suppress_hook_attention("codex", true, &hook_done));
        assert!(should_suppress_hook_attention("agy", true, &hook_perm));
        assert!(!should_suppress_hook_attention("codex", true, &custom_note));
        assert!(!should_suppress_hook_attention("codex", true, &other_tool));

        // Native extension agents (opencode/pi/omp): Integration > OSC 7501.
        assert!(accepts_status(
            "opencode",
            StatusSource::Integration,
            true,
            false
        ));
        assert!(!accepts_status(
            "opencode",
            StatusSource::Osc7501,
            false,
            true
        ));
        // Without the extension active, OSC 7501 drives status out of the box.
        assert!(accepts_status("pi", StatusSource::Osc7501, false, false));
        let oc_note = TermNotification {
            title: "OpenCode".into(),
            body: "本轮任务已结束".into(),
        };
        assert!(!should_suppress_hook_attention("opencode", true, &oc_note));
    }

    #[test]
    fn blocked_kind_and_prompt_changes_trigger_new_alerts_while_progress_ticks_do_not() {
        let perm = TermProgramStatus {
            state: ProgramState::Blocked,
            kind: Some(ProgramBlockKind::Permission),
            app: "antigravity".into(),
            title: "Tool".into(),
            progress: Some(10),
            message: "Trust this folder?".into(),
        };
        let perm_progress = TermProgramStatus {
            progress: Some(50),
            ..perm.clone()
        };
        let question = TermProgramStatus {
            kind: Some(ProgramBlockKind::Question),
            message: "Pick an option".into(),
            ..perm.clone()
        };
        let auth = TermProgramStatus {
            kind: Some(ProgramBlockKind::Auth),
            message: "Sign in required".into(),
            ..perm.clone()
        };

        let k_perm = Osc7501AlertKey::from_status(&perm);
        let k_perm_progress = Osc7501AlertKey::from_status(&perm_progress);
        let k_question = Osc7501AlertKey::from_status(&question);
        let k_auth = Osc7501AlertKey::from_status(&auth);

        assert!(should_alert_osc7501(None, &k_perm));
        assert!(!should_alert_osc7501(Some(&k_perm), &k_perm_progress));
        assert!(should_alert_osc7501(Some(&k_perm), &k_question));
        assert!(should_alert_osc7501(Some(&k_question), &k_auth));
    }

    #[test]
    fn switch_agent_clears_titles_and_authority_while_preserving_process_tracking() {
        let mut entry = AgentEntry::idle("agy".into());
        entry.process_tracked = true;
        entry.osc7501_active = true;
        entry.integration_active = true;
        entry.osc_title = Some("Old task title".into());
        entry.session_title = Some("Old session".into());
        entry.prompt_title = Some("Old prompt".into());
        entry.set_stored_title("Old durable", true);
        entry.session = Some("ses_old".into());
        entry.state = Some(AgentState::Waiting);

        entry.switch_agent("codex".into());
        assert_eq!(entry.agent, "codex");
        assert!(entry.process_tracked);
        assert!(!entry.osc7501_active);
        assert!(!entry.integration_active);
        assert_eq!(entry.osc_title, None);
        assert_eq!(entry.session_title, None);
        assert_eq!(entry.prompt_title, None);
        assert!(entry.stored_title.is_none());
        assert_eq!(entry.state, None);
        assert_eq!(entry.session, None);
        assert!(entry.last_osc7501_key.is_none());
    }

    #[test]
    fn a_restored_pane_uses_its_durable_conversation_title() {
        let mut entry = AgentEntry::idle("opencode".into());
        entry.session = Some("ses_63".into());
        entry.set_stored_title("OC | Issue #63 implementation plan review", false);

        assert_eq!(
            entry.display_title(),
            "OC | Issue #63 implementation plan review"
        );

        entry.osc_title = Some("Live OSC title".into());
        assert_eq!(entry.display_title(), "Live OSC title");
        entry.session_title = Some("Live session title".into());
        assert_eq!(entry.display_title(), "Live session title");

        entry.clear_session_titles();
        assert_eq!(entry.osc_title, None);
        assert_eq!(entry.session_title, None);
        assert_eq!(entry.prompt_title, None);
        assert!(entry.stored_title.is_none());
    }

    #[test]
    fn title_priority_puts_durable_and_osc_titles_above_the_first_prompt() {
        let mut entry = AgentEntry::idle("opencode".into());
        entry.set_stored_title("手动命名", true);
        entry.session_title = Some("Agent title".into());
        entry.osc_title = Some("Window title".into());
        entry.prompt_title = Some("First prompt".into());

        assert_eq!(entry.display_title(), "手动命名");

        entry.set_stored_title("Durable title", false);
        assert_eq!(entry.display_title(), "Agent title");
        entry.session_title = None;
        assert_eq!(entry.display_title(), "Window title");
        entry.osc_title = None;
        assert_eq!(entry.display_title(), "Durable title");
        entry.set_stored_title("", false);
        assert_eq!(entry.display_title(), "First prompt");
        entry.prompt_title = None;
        assert_eq!(entry.display_title(), "Opencode");
    }

    #[test]
    fn persisted_titles_keep_their_trust_level() {
        let mut entry = AgentEntry::idle("claude".into());
        entry.prompt_title = Some("First prompt".into());
        assert_eq!(
            entry.persisted_title(),
            Some(("First prompt", TitleTrust::Fallback))
        );
        entry.osc_title = Some("Window title".into());
        assert_eq!(
            entry.persisted_title(),
            Some(("Window title", TitleTrust::High))
        );
        entry.session_title = Some("Agent title".into());
        assert_eq!(
            entry.persisted_title(),
            Some(("Agent title", TitleTrust::High))
        );
    }

    #[test]
    fn degraded_window_titles_keep_the_last_valid_osc_title() {
        assert_eq!(
            next_osc_title(Some("Fix sidebar"), "~/github/kumu", "claude").as_deref(),
            Some("Fix sidebar")
        );
        assert_eq!(
            next_osc_title(Some("Fix sidebar"), "⠋ Claude Code", "claude").as_deref(),
            Some("Fix sidebar")
        );
        assert_eq!(next_osc_title(None, "zsh", "claude"), None);
        assert_eq!(
            next_osc_title(Some("Old"), "Fix status", "claude").as_deref(),
            Some("Fix status")
        );
    }

    #[test]
    fn a_rename_changes_only_the_named_conversation_and_can_be_cleared() {
        let mut entries = HashMap::new();
        let mut first = AgentEntry::idle("opencode".into());
        first.session = Some("ses_1".into());
        first.session_title = Some("live 1".into());
        let mut second = AgentEntry::idle("opencode".into());
        second.session = Some("ses_2".into());
        second.session_title = Some("live 2".into());
        entries.insert(PaneId(1), first);
        entries.insert(PaneId(2), second);

        let mut launches = HashMap::new();
        launches.insert(
            PaneId(1),
            PaneLaunch::resume_agent("opencode", "ses_1", None),
        );
        launches.insert(
            PaneId(2),
            PaneLaunch::resume_agent("opencode", "ses_2", None),
        );

        apply_session_rename_to(&mut entries, &launches, "opencode", "ses_1", "手动 1", true);
        assert_eq!(entries[&PaneId(1)].display_title(), "手动 1");
        assert_eq!(entries[&PaneId(2)].display_title(), "live 2");

        apply_session_rename_to(&mut entries, &launches, "opencode", "ses_1", "", false);
        assert_eq!(entries[&PaneId(1)].display_title(), "live 1");
        assert_eq!(entries[&PaneId(2)].display_title(), "live 2");
    }

    /// A reported session is the pane's identity even when Kumu will not resume
    /// it, so it outranks the spec the pane was launched with.
    #[test]
    fn a_reported_session_outranks_the_launched_one() {
        let mut entry = AgentEntry::idle("opencode".into());
        entry.session = Some("ses_reported".into());
        let launch = PaneLaunch::resume_agent("opencode", "ses_launched", None);

        assert_eq!(
            conversation(Some(&entry), Some(&launch)),
            Some(("opencode".into(), "ses_reported".into()))
        );

        entry.session = None;
        assert_eq!(
            conversation(Some(&entry), Some(&launch)),
            Some(("opencode".into(), "ses_launched".into()))
        );
        assert_eq!(conversation(Some(&entry), None), None);
        assert_eq!(conversation(None, Some(&PaneLaunch::Shell)), None);
    }

    #[test]
    fn osc7501_maps_states_and_attention_copy() {
        assert_eq!(
            osc7501_status_signal(ProgramState::Working, None),
            StatusSignal::Active(AgentState::Running)
        );
        assert_eq!(
            osc7501_status_signal(ProgramState::Blocked, None),
            StatusSignal::Active(AgentState::Waiting)
        );
        assert_eq!(
            osc7501_status_signal(ProgramState::Done, None),
            StatusSignal::Active(AgentState::Completed)
        );
        assert_eq!(
            osc7501_status_signal(ProgramState::Error, None),
            StatusSignal::Active(AgentState::Failed)
        );
        assert_eq!(
            osc7501_status_signal(ProgramState::Idle, None),
            StatusSignal::Idle
        );
        assert_eq!(
            osc7501_status_signal(ProgramState::Clear, None),
            StatusSignal::Idle
        );

        let blocked = TermProgramStatus {
            state: ProgramState::Blocked,
            kind: Some(ProgramBlockKind::Permission),
            app: "antigravity".into(),
            title: String::new(),
            progress: None,
            message: String::new(),
        };
        let alert = osc7501_attention_notification("agy", &blocked).expect("blocked alert");
        assert_eq!(alert.title, "Antigravity CLI");
        assert_eq!(alert.body, "需要你确认操作权限");

        let custom = TermProgramStatus {
            state: ProgramState::Blocked,
            kind: Some(ProgramBlockKind::Auth),
            app: "antigravity".into(),
            title: "Login".into(),
            progress: None,
            message: "Sign in required".into(),
        };
        let alert = osc7501_attention_notification("agy", &custom).expect("auth alert");
        assert_eq!(alert.title, "Antigravity CLI · Login");
        assert_eq!(alert.body, "Sign in required");

        let working = TermProgramStatus {
            state: ProgramState::Working,
            kind: None,
            app: "codex".into(),
            title: String::new(),
            progress: Some(50),
            message: String::new(),
        };
        assert_eq!(osc7501_attention_notification("codex", &working), None);
    }

    #[test]
    fn status_changes_mark_unseen_only_when_the_pane_is_not_being_watched() {
        // A transition to a state that wants the user's attention marks the
        // pane when it is off screen or not focused.
        assert!(unseen_after_status(
            false,
            Some(AgentState::Running),
            Some(AgentState::Waiting),
            false,
        ));
        assert!(unseen_after_status(
            false,
            Some(AgentState::Running),
            Some(AgentState::Completed),
            false,
        ));
        assert!(unseen_after_status(
            false,
            Some(AgentState::Running),
            Some(AgentState::Failed),
            false,
        ));

        // The same transition on the focused pane is already visible.
        assert!(!unseen_after_status(
            false,
            Some(AgentState::Running),
            Some(AgentState::Completed),
            true,
        ));

        // A repeated signal must not resurrect a marker the user cleared, even
        // while the pane is unattended.
        assert!(!unseen_after_status(
            false,
            Some(AgentState::Completed),
            Some(AgentState::Completed),
            false,
        ));
        assert!(unseen_after_status(
            true,
            Some(AgentState::Completed),
            Some(AgentState::Completed),
            false,
        ));

        // Starting a new turn or going idle no longer needs attention.
        assert!(!unseen_after_status(
            true,
            Some(AgentState::Completed),
            Some(AgentState::Running),
            false,
        ));
        assert!(!unseen_after_status(
            true,
            Some(AgentState::Waiting),
            None,
            false,
        ));
    }

    #[test]
    fn attention_kind_tracks_waiting_reason_and_clears_on_leave() {
        let mut entry = AgentEntry::idle("claude".into());
        assert_eq!(entry.attention, None);

        entry.apply_status_signal(StatusSignal::Waiting(AttentionKind::Permission));
        assert_eq!(entry.state, Some(AgentState::Waiting));
        assert_eq!(entry.attention, Some(AttentionKind::Permission));

        entry.apply_status_signal(StatusSignal::Waiting(AttentionKind::Input));
        assert_eq!(entry.state, Some(AgentState::Waiting));
        assert_eq!(entry.attention, Some(AttentionKind::Input));

        // Resume clears attention and moves Waiting -> Running.
        entry.apply_status_signal(StatusSignal::Resume);
        assert_eq!(entry.state, Some(AgentState::Running));
        assert_eq!(entry.attention, None);

        // Plain `waiting` without subtype leaves attention as None.
        entry.apply_status_signal(StatusSignal::Active(AgentState::Waiting));
        assert_eq!(entry.state, Some(AgentState::Waiting));
        assert_eq!(entry.attention, None);

        // OSC 7501 block kinds map cleanly into AttentionKind.
        assert_eq!(
            osc7501_status_signal(ProgramState::Blocked, Some(ProgramBlockKind::Permission)),
            StatusSignal::Waiting(AttentionKind::Permission)
        );
        assert_eq!(
            osc7501_status_signal(ProgramState::Blocked, Some(ProgramBlockKind::Question)),
            StatusSignal::Waiting(AttentionKind::Input)
        );
        assert_eq!(
            osc7501_status_signal(ProgramState::Blocked, Some(ProgramBlockKind::Auth)),
            StatusSignal::Waiting(AttentionKind::Input)
        );
        assert_eq!(
            osc7501_status_signal(ProgramState::Blocked, None),
            StatusSignal::Active(AgentState::Waiting)
        );
    }
}

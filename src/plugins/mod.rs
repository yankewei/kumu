//! Right-hand plugin panels.
//!
//! A plugin is a panel the home window opens from the title bar. The registry
//! below is the single place that lists them, so adding a panel means
//! implementing [`Plugin`] and adding one entry to [`specs`]. The host draws
//! the panel's title bar and close control; the plugin draws its content.
//!
//! Plugins own their refresh loop: the home window only tells a panel which
//! project is selected. A panel that polls a repository can keep itself
//! current without the workspace knowing anything about it.

pub mod artifacts;
mod git_log;
pub mod sessions;

use std::path::PathBuf;
use std::rc::Rc;

use gpui::*;

use crate::agent::AgentState;
use crate::db::{AgentSessionRecord, Project};

/// What happened to text a panel handed to a terminal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SendOutcome {
    /// The pane runs an agent, so the text was pasted and submitted.
    Submitted,
    /// The pane is a shell, or nothing could say otherwise, so the text waits
    /// on the command line for the user's Enter.
    Pasted,
}

/// One pane a panel can hand text to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PaneTarget {
    pub pane: u64,
    /// 1-based position in the visible tab's layout, so two panes running the
    /// same agent stay distinguishable in a menu.
    pub ordinal: usize,
    /// Display name of the tab containing this pane.
    pub tab_name: String,
    /// Primary display title: for agents, `AgentEntry::display_title()`;
    /// for shells, the terminal title.
    pub title: String,
    /// The registry id when the pane runs an agent (`codex`, `claude`, etc.).
    pub agent: Option<String>,
    /// The agent conversation id, when the agent reported one. Artifacts use
    /// it to group by session rather than by the pane that happened to publish.
    pub agent_session_id: Option<String>,
    /// Live agent state (`Working`, `Waiting`, `Idle`), when known.
    pub state: Option<AgentState>,
    /// The pane the project had focused when the panel asked.
    pub focused: bool,
    /// A status change in this pane the user has not looked at yet.
    pub unseen: bool,
}

impl PaneTarget {
    /// Human-readable agent name from the registry (e.g. `"Codex"`, `"Claude Code"`).
    pub fn agent_name(&self) -> Option<&'static str> {
        let id = self.agent.as_deref()?;
        crate::agent::AGENTS
            .iter()
            .find(|a| a.id.eq_ignore_ascii_case(id) || a.name.eq_ignore_ascii_case(id))
            .map(|a| a.name)
    }

    /// Embedded logo asset path for this pane's agent, if any.
    pub fn agent_logo(&self) -> Option<&'static str> {
        let id = self.agent.as_deref()?;
        crate::agent::AGENTS
            .iter()
            .find(|a| a.id.eq_ignore_ascii_case(id) || a.name.eq_ignore_ascii_case(id))
            .and_then(|a| a.logo)
    }

    /// How the target reads in compact buttons or sent receipts.
    pub fn label(&self) -> String {
        if !self.title.is_empty() {
            self.title.clone()
        } else if let Some(name) = self.agent_name() {
            format!("{name} · 窗格 {}", self.ordinal)
        } else {
            format!("窗格 {}", self.ordinal)
        }
    }

    /// Secondary metadata line shown in target picker rows.
    pub fn subtitle(&self) -> String {
        let mut parts = Vec::with_capacity(4);
        if let Some(name) = self.agent_name() {
            parts.push(name.to_string());
        } else if let Some(agent) = &self.agent {
            parts.push(agent.clone());
        } else {
            parts.push("Shell".to_string());
        }
        if !self.tab_name.is_empty() {
            parts.push(self.tab_name.clone());
        }
        parts.push(format!("窗格 {}", self.ordinal));
        if self.focused {
            parts.push("当前聚焦".to_string());
        }
        parts.join(" · ")
    }
}

/// The window's send function, erased so a panel holds no window type. `None`
/// means the focused pane, which is what a panel without a target list uses.
type SendFn = dyn Fn(i64, Option<u64>, &str, &mut App) -> Result<SendOutcome, String>;

/// The window's pane listing, erased the same way.
type PanesFn = dyn Fn(i64, &App) -> Vec<PaneTarget>;

type DismissSheetFn = dyn Fn(&mut App);
type OpenSheetFn = dyn Fn(ActiveSheet, &mut Window, &mut App);
type CloseSheetFn = dyn Fn(&mut Window, &mut App);
type ProjectAllPanesFn = dyn Fn(i64, &App) -> Vec<PaneTarget>;
type ListSessionsFn = dyn Fn(i64, &App) -> Vec<AgentSessionRecord>;
type MutateSessionFn = dyn Fn(SessionMutation, &mut App);
type OpenSessionFn = dyn Fn(SessionOpenRequest, &mut Window, &mut App);
type SiblingProjectsFn = dyn Fn(i64, &App) -> Vec<PluginProject>;

/// Mutations the Sessions panel performs on the durable `agent_sessions` index.
#[derive(Clone, Debug)]
pub enum SessionMutation {
    SetPinned {
        project_id: i64,
        agent: String,
        session_id: String,
        pinned: bool,
    },
    Rename {
        project_id: i64,
        agent: String,
        session_id: String,
        title: String,
    },
    Delete {
        project_id: i64,
        agent: String,
        session_id: String,
    },
}

/// Window actions triggered from a session row or header control.
#[derive(Clone, Debug)]
pub enum SessionOpenRequest {
    FocusPane(u64),
    Resume {
        project_id: i64,
        agent: String,
        session_id: String,
        cwd: String,
        new_tab: bool,
    },
    Handoff {
        project_id: i64,
        target_agent: String,
        cwd: String,
        context_prompt: String,
    },
    NewAgentSplit {
        project_id: i64,
        agent: String,
    },
    /// Open the artifacts drawer filtered to one conversation. `session_key`
    /// is the artifact key (`agent-session:<id>`), not the row key.
    OpenArtifactsPanel {
        project_id: i64,
        session_key: String,
        session_title: String,
    },
    /// Close the open plugin panel and give the keyboard back to the terminal.
    ClosePanel,
    /// Re-run the on-disk conversation scan, bypassing its throttle.
    RescanSessions,
}

#[derive(Clone)]
pub struct SessionHostTools {
    project_panes: Rc<ProjectAllPanesFn>,
    list_sessions: Rc<ListSessionsFn>,
    mutate_session: Rc<MutateSessionFn>,
    open_session: Rc<OpenSessionFn>,
    siblings: Rc<SiblingProjectsFn>,
}

impl SessionHostTools {
    pub fn new(
        project_panes: impl Fn(i64, &App) -> Vec<PaneTarget> + 'static,
        list_sessions: impl Fn(i64, &App) -> Vec<AgentSessionRecord> + 'static,
        mutate_session: impl Fn(SessionMutation, &mut App) + 'static,
        open_session: impl Fn(SessionOpenRequest, &mut Window, &mut App) + 'static,
        sibling_projects: impl Fn(i64, &App) -> Vec<PluginProject> + 'static,
    ) -> Self {
        Self {
            project_panes: Rc::new(project_panes),
            list_sessions: Rc::new(list_sessions),
            mutate_session: Rc::new(mutate_session),
            open_session: Rc::new(open_session),
            siblings: Rc::new(sibling_projects),
        }
    }
}

/// A mounted full-window sheet overlay together with a graceful dismiss trigger
/// that plays the sheet's slide-out animation before the host unmounts it.
#[derive(Clone)]
pub struct ActiveSheet {
    pub view: AnyView,
    dismiss: Rc<DismissSheetFn>,
}

impl ActiveSheet {
    pub fn new(view: AnyView, dismiss: impl Fn(&mut App) + 'static) -> Self {
        Self {
            view,
            dismiss: Rc::new(dismiss),
        }
    }

    pub fn dismiss(&self, cx: &mut App) {
        (self.dismiss)(cx);
    }
}

/// The panes a panel may hand text to, as the host sees them.
///
/// A panel shows facts about a project; when the user wants the agent working
/// in that project to act on them, the panel hands the text here and the window
/// routes it to the chosen pane. The closures keep plugins free of the window
/// type.
#[derive(Clone)]
pub struct PluginHost {
    send: Rc<SendFn>,
    panes: Rc<PanesFn>,
    open_sheet: Option<Rc<OpenSheetFn>>,
    close_sheet: Option<Rc<CloseSheetFn>>,
    sessions: Option<SessionHostTools>,
}

impl PluginHost {
    /// A host that can also name every pane in a project.
    pub fn with_panes(
        send: impl Fn(i64, Option<u64>, &str, &mut App) -> Result<SendOutcome, String> + 'static,
        panes: impl Fn(i64, &App) -> Vec<PaneTarget> + 'static,
    ) -> Self {
        Self {
            send: Rc::new(send),
            panes: Rc::new(panes),
            open_sheet: None,
            close_sheet: None,
            sessions: None,
        }
    }

    /// Attach full-window Pure Rust NSH sheet open/close handlers.
    pub fn with_sheet_tools(
        mut self,
        open_sheet: impl Fn(ActiveSheet, &mut Window, &mut App) + 'static,
        close_sheet: impl Fn(&mut Window, &mut App) + 'static,
    ) -> Self {
        self.open_sheet = Some(Rc::new(open_sheet));
        self.close_sheet = Some(Rc::new(close_sheet));
        self
    }

    /// Attach session-index queries and pane resumption callbacks.
    pub fn with_session_tools(mut self, tools: SessionHostTools) -> Self {
        self.sessions = Some(tools);
        self
    }

    /// Every pane across all tabs of `project`.
    pub fn all_project_panes(&self, project: i64, cx: &App) -> Vec<PaneTarget> {
        match &self.sessions {
            Some(tools) => (tools.project_panes)(project, cx),
            None => (self.panes)(project, cx),
        }
    }

    /// Other worktrees of the same repository, so the sessions drawer can show
    /// conversations from sibling branches.
    pub fn sibling_projects(&self, project: i64, cx: &App) -> Vec<PluginProject> {
        self.sessions
            .as_ref()
            .map(|tools| (tools.siblings)(project, cx))
            .unwrap_or_default()
    }

    /// Recorded resumable sessions for `project`.
    pub fn project_sessions(&self, project: i64, cx: &App) -> Vec<AgentSessionRecord> {
        self.sessions
            .as_ref()
            .map(|tools| (tools.list_sessions)(project, cx))
            .unwrap_or_default()
    }

    pub fn mutate_session(&self, op: SessionMutation, cx: &mut App) {
        if let Some(tools) = &self.sessions {
            (tools.mutate_session)(op, cx);
        }
    }

    pub fn open_session(&self, req: SessionOpenRequest, window: &mut Window, cx: &mut App) {
        if let Some(tools) = &self.sessions {
            (tools.open_session)(req, window, cx);
        }
    }

    /// Write `text` into the focused pane of `project`.
    pub fn send_to_focused_pane(
        &self,
        project: i64,
        text: &str,
        cx: &mut App,
    ) -> Result<SendOutcome, String> {
        (self.send)(project, None, text, cx)
    }

    /// Write `text` into one pane of `project`.
    pub fn send_to_pane(
        &self,
        project: i64,
        pane: u64,
        text: &str,
        cx: &mut App,
    ) -> Result<SendOutcome, String> {
        (self.send)(project, Some(pane), text, cx)
    }

    /// The panes `project` shows, in layout order. Empty when the host cannot
    /// list them, which leaves a panel on the focused pane alone.
    pub fn panes(&self, project: i64, cx: &App) -> Vec<PaneTarget> {
        (self.panes)(project, cx)
    }

    /// Present a full-window Pure Rust NSH sheet overlay (e.g. Diff Review).
    pub fn open_sheet(&self, sheet: ActiveSheet, window: &mut Window, cx: &mut App) {
        if let Some(open_sheet) = &self.open_sheet {
            (open_sheet)(sheet, window, cx);
        }
    }

    /// Dismiss the active full-window sheet overlay and restore terminal focus.
    pub fn close_sheet(&self, window: &mut Window, cx: &mut App) {
        if let Some(close_sheet) = &self.close_sheet {
            (close_sheet)(window, cx);
        }
    }
}

/// The project a plugin panel is showing.
#[derive(Clone, Debug)]
pub struct PluginProject {
    pub id: i64,
    pub name: String,
    pub path: PathBuf,
    /// Current branch for this checkout, when the host has probed Git.
    pub branch_name: Option<String>,
}

impl PartialEq for PluginProject {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id && self.path == other.path
    }
}

impl Eq for PluginProject {}

impl From<&Project> for PluginProject {
    fn from(project: &Project) -> Self {
        Self {
            id: project.id,
            name: project.name.clone(),
            path: PathBuf::from(&project.path),
            branch_name: None,
        }
    }
}

/// What a plugin panel implements to join the registry.
///
/// `new` builds the panel for the selected project (or none) and starts
/// whatever work it needs. `set_project` follows the selection; a panel whose
/// project did not change can ignore the call.
pub trait Plugin: Render + 'static {
    const ID: &'static str;
    const TITLE: &'static str;
    /// Asset path for the title-bar button and the panel header.
    const ICON: &'static str;

    fn new(
        project: Option<PluginProject>,
        host: PluginHost,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self;

    fn set_project(&mut self, project: Option<PluginProject>, cx: &mut Context<Self>);

    /// Re-read live host state after a pane focus, status or title change.
    ///
    /// Panels that only poll can ignore this. The home window calls it for the
    /// open panel on semantic events, not on every frame, so it must stay cheap
    /// and must not re-scan the disk.
    fn sync_live(&mut self, _cx: &mut Context<Self>) {}
}

/// One registered plugin. `Plugin` is generic over its own context, so the
/// registry erases it to a constructor and a project setter.
#[derive(Clone)]
pub struct PluginSpec {
    pub id: &'static str,
    pub title: &'static str,
    pub icon: &'static str,
    create: fn(Option<PluginProject>, PluginHost, &mut Window, &mut App) -> AnyView,
    set_project: fn(&AnyView, Option<PluginProject>, &mut App),
    sync_live: fn(&AnyView, &mut App),
}

impl PluginSpec {
    fn of<P: Plugin>() -> Self {
        Self {
            id: P::ID,
            title: P::TITLE,
            icon: P::ICON,
            create: |project, host, window, cx| {
                cx.new(|cx| P::new(project, host, window, cx)).into()
            },
            set_project: |view, project, cx| {
                let Ok(panel) = view.clone().downcast::<P>() else {
                    return;
                };
                panel.update(cx, |panel, cx| panel.set_project(project, cx));
            },
            sync_live: |view, cx| {
                let Ok(panel) = view.clone().downcast::<P>() else {
                    return;
                };
                panel.update(cx, |panel, cx| panel.sync_live(cx));
            },
        }
    }

    pub fn create(
        &self,
        project: Option<PluginProject>,
        host: PluginHost,
        window: &mut Window,
        cx: &mut App,
    ) -> AnyView {
        (self.create)(project, host, window, cx)
    }

    pub fn set_project(&self, view: &AnyView, project: Option<PluginProject>, cx: &mut App) {
        (self.set_project)(view, project, cx)
    }

    pub fn sync_live(&self, view: &AnyView, cx: &mut App) {
        (self.sync_live)(view, cx)
    }
}

/// Every plugin, in title-bar order.
pub fn specs() -> impl Iterator<Item = PluginSpec> {
    [
        PluginSpec::of::<sessions::SessionsPanel>(),
        PluginSpec::of::<git_log::GitLogPanel>(),
        PluginSpec::of::<artifacts::ArtifactsPanel>(),
    ]
    .into_iter()
}

pub fn spec(id: &str) -> Option<PluginSpec> {
    specs().find(|spec| spec.id == id)
}

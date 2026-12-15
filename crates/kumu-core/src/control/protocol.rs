use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::sync::mpsc::Sender;

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum ScrollDirection {
    Up,
    Down,
}

impl ScrollDirection {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Up => "up",
            Self::Down => "down",
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "op", rename_all = "camelCase")]
pub enum Request {
    /// Every pane and the facts the app knows about it.
    Panes,
    /// One pane's screen, preceded by some scrollback, as plain text.
    Read {
        /// A pane id, a direction (`left`/`right`/`up`/`down`), or `focused`.
        pane: PaneTarget,
        /// The caller's own pane, which a direction is relative to.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        from: Option<u64>,
        /// Scrollback rows above the screen.
        #[serde(default)]
        history: usize,
    },
    /// Scroll a pane up (older content) or down (newer content).
    Scroll {
        pane: PaneTarget,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        from: Option<u64>,
        direction: ScrollDirection,
        /// Number of lines / wheel ticks. Defaults to half the pane height.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        lines: Option<u16>,
        /// Optional 0-based column for mouse-wheel TUIs (defaults to `cols / 3`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        col: Option<u16>,
        /// Optional 0-based row for mouse-wheel TUIs (defaults to `rows / 2`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        row: Option<u16>,
    },
    /// Split a pane and start an agent in the new one.
    Split {
        /// `right` or `down`: Kumu appends a pane after its target, so there
        /// is no left or up.
        direction: String,
        /// A registry id (`codex`) or display name (`Codex`).
        agent: String,
        /// The pane the split grows from; the focused pane when absent.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        from: Option<u64>,
        /// Sent once the agent has drawn its prompt, so the new pane starts
        /// working instead of waiting for someone to type.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        prompt: Option<String>,
    },
    /// Type text into an agent pane.
    Send {
        pane: PaneTarget,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        from: Option<u64>,
        text: String,
        /// Press Enter after the text. A program left without it keeps the
        /// text on its input line.
        #[serde(default = "submit_by_default")]
        enter: bool,
    },
    /// Press one key in a pane. This is what the phone key bar uses; `Send`
    /// is for text, and a TUI that needs Esc/Ctrl-C/arrows cannot use it.
    Key {
        pane: PaneTarget,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        from: Option<u64>,
        /// `enter`, `escape`, `tab`, `up`, `down`, `left`, `right`, `f1`..`f12`,
        /// or a single character. `ctrl-` and `alt-` prefixes are accepted
        /// (`ctrl-c`, `alt-enter`).
        key: String,
    },
    /// Close a pane. Refuses to close the caller's own pane unless `allow_self`.
    Close {
        pane: PaneTarget,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        from: Option<u64>,
        #[serde(default)]
        allow_self: bool,
    },
    /// Wait until an agent pane enters a terminal/attention state (`waiting`,
    /// `completed`, `failed`) or exits.
    Wait {
        pane: PaneTarget,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        from: Option<u64>,
        #[serde(default = "default_wait_timeout")]
        timeout_secs: u64,
        #[serde(default)]
        next: bool,
    },
    /// Tell the app an artifact was published, so the drawer can refresh and
    /// mark the project unread. `from` is absent when the CLI runs outside a
    /// Kumu pane; `project_path` always identifies the project.
    ArtifactPublished {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        from: Option<u64>,
        #[serde(rename = "projectPath")]
        project_path: String,
        artifact: String,
    },
    /// Open one artifact's reading sheet in the app.
    ArtifactOpen {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        from: Option<u64>,
        #[serde(rename = "projectPath")]
        project_path: String,
        artifact: String,
    },
}

fn submit_by_default() -> bool {
    true
}

/// How long `pane wait` blocks by default. Kept under the Bash tool timeout
/// most agents run with (120s), so a wait that is still running when the agent
/// gives up is the agent's choice (`--timeout`), not a surprise.
pub(super) const DEFAULT_WAIT_TIMEOUT_SECS: u64 = 110;
pub(super) const MAX_WAIT_TIMEOUT_SECS: u64 = 3600;

fn default_wait_timeout() -> u64 {
    DEFAULT_WAIT_TIMEOUT_SECS
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(untagged)]
pub enum PaneTarget {
    Id(u64),
    Name(String),
}

/// One request line: the request itself, plus the pid of the Kumu the caller
/// belongs to. A pane sends its own app's pid so a socket served by another
/// Kumu instance refuses the request instead of acting on the wrong window.
/// A caller outside any pane (a plain terminal) sends none and is accepted.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RequestLine {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pid: Option<u32>,
    #[serde(flatten)]
    pub request: Request,
}

/// What a pane is, without its screen. This is the row both `panes` and a
/// read's header are built from.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PaneSummary {
    pub id: u64,
    pub project: i64,
    pub project_name: String,
    /// The program's own title, else the program's name.
    pub title: String,
    /// The program this pane started.
    pub command: String,
    pub cwd: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    /// The window's focused pane.
    pub focused: bool,
    /// In the project the window is showing.
    pub selected: bool,
    /// The project root the drawer scopes to and `artifact open` switches to.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub project_path: String,
    /// The agent-side conversation id, when the agent reported one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_session_id: Option<String>,
    /// The tab that owns this pane, as the user named it.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub tab_name: String,
    /// Active agent state (`running` / `waiting` / `completed` / `failed`),
    /// or `idle` when the agent is alive and waiting for nothing.
    #[serde(default = "idle_state")]
    pub state: String,
    /// Why the agent is waiting, when that is known (`permission` / `input`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attention: Option<String>,
    /// A status change the user has not looked at yet.
    #[serde(default)]
    pub unread: bool,
    pub cols: u16,
    pub rows: u16,
    pub exited: bool,
}

fn idle_state() -> String {
    "idle".to_string()
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PaneContent {
    pub pane: PaneSummary,
    pub text: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SplitResult {
    /// The pane that was added.
    pub pane: PaneSummary,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SendResult {
    pub pane: PaneSummary,
    /// Whether Enter follows the text.
    pub submitted: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CloseResult {
    pub pane: u64,
    pub closed: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WaitResult {
    pub pane: PaneSummary,
    /// Resulting agent state (`waiting`, `completed`, `failed`, or `exited`).
    pub state: String,
    pub elapsed_ms: u64,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScrollResult {
    pub pane: PaneSummary,
    pub direction: ScrollDirection,
    /// Requested (or default half-screen) lines / wheel ticks.
    pub lines: u16,
    /// Actual primary-screen viewport offset delta (`0` = already at limit),
    /// or `None` when forwarded to a TUI (`mouse_tracking` / `alt_screen`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub moved: Option<i32>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ArtifactNotifyResult {
    /// Whether the reading sheet was opened (`artifactOpen` only).
    pub opened: bool,
}

/// One workspace project returned to remote clients for creating new terminals.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectSummary {
    pub id: i64,
    pub name: String,
    pub path: String,
    pub selected: bool,
}

/// Projects removed by a remote `project.remove` request: the requested
/// project plus any linked worktrees removed with it.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoveProjectResult {
    pub project: i64,
    pub removed_projects: Vec<i64>,
}

/// Effective dimensions after a remote `pane.resize`.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ResizeResult {
    pub pane: PaneSummary,
    pub cols: u16,
    pub rows: u16,
}

/// Live PTY stream handle returned to a remote client on `pane.attach`.
pub struct AttachedPane {
    pub pane: PaneSummary,
    /// Viewport the attached client renders (after an optional attach-time resize).
    pub cols: u16,
    pub rows: u16,
    pub initial_ansi: Vec<u8>,
    pub rx: std::sync::mpsc::Receiver<Vec<u8>>,
    pub lease: crate::term::PtyLease,
}

#[derive(Clone, Debug)]
pub struct ControlError {
    pub kind: &'static str,
    pub message: String,
}

impl ControlError {
    pub fn new(kind: &'static str, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
        }
    }
}

/// A request the server forwards to the home window. The reply channel is a
/// plain `std` sender: the UI thread answers it, sometimes from a background
/// task, and the socket thread is already blocking on it.
pub enum Command {
    Panes {
        reply: Sender<Result<Vec<PaneSummary>, ControlError>>,
    },
    Read {
        target: PaneTarget,
        from: Option<u64>,
        history: usize,
        reply: Sender<Result<PaneContent, ControlError>>,
    },
    Scroll {
        target: PaneTarget,
        from: Option<u64>,
        direction: ScrollDirection,
        lines: Option<u16>,
        col: Option<u16>,
        row: Option<u16>,
        reply: Sender<Result<ScrollResult, ControlError>>,
    },
    Split {
        direction: String,
        agent: String,
        from: Option<u64>,
        prompt: Option<String>,
        cancelled: Arc<AtomicBool>,
        reply: Sender<Result<SplitResult, ControlError>>,
    },
    Send {
        target: PaneTarget,
        from: Option<u64>,
        text: String,
        enter: bool,
        allow_shell: bool,
        reply: Sender<Result<SendResult, ControlError>>,
    },
    Key {
        target: PaneTarget,
        from: Option<u64>,
        key: String,
        allow_shell: bool,
        reply: Sender<Result<PaneSummary, ControlError>>,
    },
    /// List open workspace projects (for remote terminal creation).
    Projects {
        reply: Sender<Result<Vec<ProjectSummary>, ControlError>>,
    },
    /// Create a new shell terminal pane in `project` (or the selected project).
    NewTerminal {
        project: Option<i64>,
        reply: Sender<Result<PaneSummary, ControlError>>,
    },
    /// Remove a project (and its linked worktrees) from the workspace,
    /// closing all terminals owned by the removed projects.
    RemoveProject {
        project: i64,
        reply: Sender<Result<RemoveProjectResult, ControlError>>,
    },
    /// Attach to a pane's raw PTY output byte stream (initial ANSI snapshot + live chunks).
    /// `size` resizes the PTY before the snapshot is taken, so a remote client
    /// receives a screen that already matches its viewport in one round trip.
    Attach {
        target: PaneTarget,
        size: Option<(u16, u16)>,
        reply: Sender<Result<AttachedPane, ControlError>>,
    },
    /// Write raw terminal input bytes (UTF-8 text or VT escape sequences) to an agent pane.
    Input {
        target: PaneTarget,
        bytes: Vec<u8>,
        reply: Sender<Result<PaneSummary, ControlError>>,
    },
    /// Resize a pane's PTY to match an attached remote viewport.
    Resize {
        target: PaneTarget,
        cols: u16,
        rows: u16,
        wait_redraw: bool,
        reply: Sender<Result<ResizeResult, ControlError>>,
    },
    Close {
        target: PaneTarget,
        from: Option<u64>,
        allow_self: bool,
        reply: Sender<Result<CloseResult, ControlError>>,
    },
    Wait {
        target: PaneTarget,
        from: Option<u64>,
        timeout_secs: u64,
        next: bool,
        cancelled: Arc<AtomicBool>,
        reply: Sender<Result<WaitResult, ControlError>>,
    },
    ArtifactPublished {
        from: Option<u64>,
        project_path: String,
        artifact: String,
        reply: Sender<Result<ArtifactNotifyResult, ControlError>>,
    },
    ArtifactOpen {
        from: Option<u64>,
        project_path: String,
        artifact: String,
        reply: Sender<Result<ArtifactNotifyResult, ControlError>>,
    },
}

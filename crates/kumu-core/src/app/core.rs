//! Framework-free application core: projects and live/parked
//! terminal sessions — completely independent of GPUI or NSH.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use futures::channel::mpsc::UnboundedReceiver;

use crate::agent::launch::{AgentCommand, PaneLaunch, SESSION_PREFIX, authenticated_session};
use crate::agent::status::{
    STATUS_PREFIX, StatusSignal, TITLE_PREFIX, TITLE_PROMPT_PREFIX, clean_reported_title,
    clean_session_title,
};
use crate::db::{AgentSessionRecord, Project, Store, TitleTrust, db_path};
use crate::term::{
    KeyInput, MouseInput, MouseMods, Snapshot, Term, TermColors, TermNotification,
    TermProgramStatus, shown_title,
};

/// The shown OSC title when it differs from the last one published. Spinner
/// frames and blinking status marks normalize to the same value, so they do
/// not keep emitting `PaneTitle`.
fn changed_pane_title(last_title: &str, raw_title: &str) -> Option<String> {
    let shown = shown_title(raw_title);
    (shown != last_title).then_some(shown)
}

/// A resumed conversation that dies almost immediately usually names a session
/// that no longer exists. One fresh-conversation retry is better than dropping
/// the pane to a shell on the first bad id; a second failure still becomes a
/// shell, so a broken agent cannot loop.
pub(crate) fn resume_failed(launch: &PaneLaunch, started: Instant) -> bool {
    matches!(
        launch,
        PaneLaunch::Agent {
            session: Some(_),
            ..
        }
    ) && started.elapsed() < Duration::from_secs(5)
}

/// How many terminal processes may stay running at once.
///
/// A terminal past the cap is stopped, least recently shown first — but only a
/// parked one: a terminal a pane is showing is never stopped, so the cap is
/// soft when every process is on screen. Showing a stopped pane again starts
/// a new shell.
pub const MAX_LIVE_TERMINALS: usize = 12;

/// Why deleting a project failed.
///
/// The human-readable database error is also emitted as
/// [`WorkspaceEvent::Failed`]; this type lets callers distinguish success from
/// failure without returning `Result<_, ()>` from a library API.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeleteProjectError(pub String);

impl std::fmt::Display for DeleteProjectError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for DeleteProjectError {}

/// What changed in the workspace, for any UI layer (GPUI or NSH) that draws it.
#[derive(Clone, Debug)]
pub enum WorkspaceEvent {
    /// Something the home view draws: the project list.
    Changed,
    /// A persistence write failed. The home window shows the message until the
    /// user dismisses it, instead of leaving the action looking like a no-op.
    Failed(String),
    /// A pane's terminal grid changed. Only that pane draws it.
    Frame(u64),
    /// An explicit OSC notification from a visible or parked terminal.
    Attention {
        terminal: u64,
        project: i64,
        notification: TermNotification,
    },
    /// A pane's shell exited cleanly. The home window closes that pane. The
    /// project stays; with no pane left, its tree is empty.
    PaneExited { pane: u64, project: i64 },
    /// A pane's agent exited. The pane stays: it restarts the same agent with
    /// a new conversation when `resume_failed`, otherwise it becomes a shell
    /// and the old conversation is not resumed again.
    AgentExited {
        pane: u64,
        project: i64,
        resume_failed: bool,
    },
    /// An agent reported the conversation it is running, for the pane that
    /// owns its terminal. The home window stores it with the pane.
    Session {
        pane: u64,
        agent: String,
        session: String,
    },
    /// An agent reported a status transition on its silent OSC channel.
    AgentStatus {
        pane: u64,
        project: i64,
        agent: String,
        signal: StatusSignal,
    },
    /// A terminal reported an aggregated OSC 7501 program status update.
    ProgramStatus {
        terminal: u64,
        pane: u64,
        project: i64,
        status: TermProgramStatus,
    },
    /// An agent reported a session or first-prompt title on its silent OSC channel.
    AgentTitle {
        pane: u64,
        project: i64,
        agent: String,
        title: String,
        is_prompt: bool,
    },
    /// A terminal's OSC 0/2 window title changed (visible or parked).
    PaneTitle {
        pane: u64,
        project: i64,
        title: String,
    },
    /// A terminal requested writing text to the system clipboard (OSC 52 / 1337 / 5522).
    ClipboardWrite(String),
}

/// Handle returned when [`WorkspaceCore`] spawns a new terminal process so the
/// host runtime (GPUI task or NSH/background thread) can watch its wake stream
/// and drive [`WorkspaceCore::drain_terminal`].
pub struct SpawnedTerminal {
    pub term_id: u64,
    pub wake: UnboundedReceiver<()>,
}

/// Outcome of binding a freshly created terminal project to the directory its
/// shell moved into.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProjectDirSync {
    /// The project kept its id (its name, path, or worktree parent updated in
    /// place, or sibling worktrees attached below it).
    Updated { id: i64, path_changed: bool },
    /// The terminal should move from the source project into `target_id`
    /// without interrupting its PTY process.
    Migrate {
        target_id: i64,
        /// Whether the empty temporary source project row was removed from the
        /// store.
        removed_source: bool,
    },
}

/// One native TUI process and where it is drawn.
pub struct LiveTerm {
    pub term: Term,
    /// Project this process was started in.
    pub project: i64,
    /// Working directory the PTY was originally spawned in, used to tell an
    /// explicit OSC 7 update from the static launch fallback.
    pub launch_cwd: String,
    /// The pane showing it, or `None` while parked: its project was hidden,
    /// and the process keeps running so switching back reattaches the same
    /// shell instead of restarting it.
    pub pane: Option<u64>,
    /// Pane that owned this process before its project was hidden.
    pub parked_for: Option<u64>,
    /// What this process was started with. An agent exit turns the pane into
    /// a shell; a shell exit closes the pane.
    pub launch: PaneLaunch,
    /// When the process started, so an immediate failure can be told from a
    /// conversation the user actually ended.
    pub started: Instant,
    pub last_notification: Option<(Instant, TermNotification)>,
    /// Last shown OSC 0/2 title, so `PaneTitle` only fires on a meaningful change.
    pub last_title: String,
}

/// Pure-Rust application state: projects and live/parked terminals.
///
/// Holds no UI framework types; UI layers (GPUI today, NSH next) interact with
/// it via methods and consume emitted [`WorkspaceEvent`]s.
pub struct WorkspaceCore {
    pub(crate) store: Store,
    /// Whether `store` is the on-disk database. An in-memory fallback still
    /// gets its first-run project, because nothing else persists.
    pub(crate) persistent: bool,
    pub(crate) projects: Vec<Project>,
    /// Project ids whose directory is a linked git worktree (cached on refresh
    /// so UI snapshots never hit the filesystem on render).
    pub(crate) worktree_projects: HashSet<i64>,
    /// Native TUI processes keyed by a stable terminal id.
    pub terms: HashMap<u64, LiveTerm>,
    /// Which terminal each pane shows right now.
    pub pane_term: HashMap<u64, u64>,
    /// Least recently shown first. Only terminals whose process is still running.
    pub term_lru: Vec<u64>,
    pub next_term: u64,
    /// A database failure from before any view could subscribe. The home window
    /// reads it once at construction and shows it like a later [`WorkspaceEvent::Failed`].
    pub(crate) startup_error: Option<String>,
    /// The home window's last layout JSON, handed to the view once at startup.
    pub(crate) saved_workspace: Option<String>,
    /// Whether this process bootstrapped a brand-new persistent workspace.
    pub(crate) first_run: bool,
}

impl WorkspaceCore {
    pub fn open_default() -> Self {
        // A database that cannot be opened must not take the window down with
        // it: keep working from memory for this run, and say that nothing will
        // be saved rather than dying before there is anywhere to say it.
        let (store, mut startup_error, persistent) = match Store::open(&db_path()) {
            Ok(store) => (store, None, true),
            Err(error) => (
                Store::in_memory().expect("in-memory sqlite db"),
                Some(format!("无法打开本地数据库：{error}。本次更改不会保存。")),
                false,
            ),
        };
        let saved_workspace = match store.workspace_state() {
            Ok(state) => state,
            Err(error) => {
                startup_error.get_or_insert_with(|| format!("读取工作区布局失败：{error}。"));
                None
            }
        };
        let mut core = Self {
            store,
            persistent,
            projects: Vec::new(),
            worktree_projects: HashSet::new(),
            terms: HashMap::new(),
            pane_term: HashMap::new(),
            term_lru: Vec::new(),
            next_term: 1,
            startup_error,
            saved_workspace,
            first_run: false,
        };
        core.bootstrap();
        core
    }

    #[doc(hidden)]
    pub fn in_memory() -> Self {
        Self {
            store: Store::in_memory().expect("test store"),
            persistent: false,
            projects: Vec::new(),
            worktree_projects: HashSet::new(),
            terms: HashMap::new(),
            pane_term: HashMap::new(),
            term_lru: Vec::new(),
            next_term: 1,
            startup_error: None,
            saved_workspace: None,
            first_run: false,
        }
    }

    fn emit(&mut self, events: &mut Vec<WorkspaceEvent>, event: WorkspaceEvent) {
        events.push(event);
    }

    fn emit_failed(
        &mut self,
        events: &mut Vec<WorkspaceEvent>,
        action: &str,
        error: impl std::fmt::Display,
    ) {
        self.emit(events, WorkspaceEvent::Failed(format!("{action}：{error}")));
    }

    /// Take the failure recorded before any view subscribed.
    pub fn take_startup_error(&mut self) -> Option<String> {
        self.startup_error.take()
    }

    /// Take the layout JSON loaded before the home view existed.
    pub fn take_saved_workspace(&mut self) -> Option<String> {
        self.saved_workspace.take()
    }

    /// Replace the saved layout, reporting a write failure via `events`.
    pub fn save_workspace_state(&mut self, json: &str, events: &mut Vec<WorkspaceEvent>) -> bool {
        match self.store.save_workspace_state(json) {
            Ok(()) => true,
            Err(error) => {
                self.emit_failed(events, "保存工作区布局失败", error);
                false
            }
        }
    }

    /// A first run gets a project for the current directory, so the window
    /// never opens onto nothing. The seeded flag keeps an intentionally
    /// emptied workspace empty on later launches.
    fn bootstrap(&mut self) {
        let seeded = self.persistent
            && match self.store.setting(crate::db::SETTING_SEEDED) {
                Ok(Some(_)) => true,
                Ok(None) => false,
                // Do not re-seed on a transient DB error.
                Err(_) => true,
            };
        if !seeded {
            self.first_run = self.persistent;
            let seeded_ok = match self.store.projects() {
                Ok(projects) if projects.is_empty() => {
                    insert_bootstrap_project(&self.store).is_some()
                }
                Ok(_) => true,
                Err(_) => false,
            };
            if seeded_ok && self.persistent {
                let _ = self.store.set_setting(crate::db::SETTING_SEEDED, "1");
            }
        }
        self.refresh();
        self.group_orphan_worktrees();
    }

    /// Older databases may hold a worktree project whose repository row was
    /// never created. Give each orphaned linked worktree its repository group
    /// header once at startup so the sidebar nests it immediately.
    fn group_orphan_worktrees(&mut self) {
        let orphans: Vec<(i64, String)> = self
            .projects
            .iter()
            .filter(|project| project.parent_id.is_none())
            .map(|project| (project.id, project.path.clone()))
            .collect();
        let mut events = Vec::new();
        let mut changed = false;
        for (id, path) in orphans {
            if let Some(parent_id) = self
                .worktree_repository_id(Path::new(&path), &mut events)
                .filter(|&pid| pid != id)
                && self.store.set_project_parent(id, Some(parent_id)).is_ok()
            {
                changed = true;
            }
        }
        if changed {
            self.refresh();
        }
    }

    pub fn first_run(&self) -> bool {
        self.first_run
    }

    fn refresh(&mut self) {
        match self.store.projects() {
            Ok(projects) => {
                self.worktree_projects = projects
                    .iter()
                    .filter(|project| {
                        project.parent_id.is_some()
                            || worktree_parent_root(Path::new(&project.path)).is_some()
                    })
                    .map(|project| project.id)
                    .collect();
                self.projects = projects;
            }
            Err(error) => eprintln!("[app] 读取项目列表失败：{error}"),
        }
    }

    pub fn projects(&self) -> &[Project] {
        &self.projects
    }

    pub fn worktree_projects(&self) -> &HashSet<i64> {
        &self.worktree_projects
    }

    pub fn is_project_worktree(&self, id: i64) -> bool {
        self.worktree_projects.contains(&id)
    }

    pub fn project(&self, id: i64) -> Option<&Project> {
        self.projects.iter().find(|project| project.id == id)
    }

    /// The first project, creating the first-run one when the list is empty.
    pub fn ensure_project(&mut self, events: &mut Vec<WorkspaceEvent>) -> Option<i64> {
        if let Some(id) = self.projects.first().map(|project| project.id) {
            return Some(id);
        }
        let Some(id) = insert_bootstrap_project(&self.store) else {
            self.emit(
                events,
                WorkspaceEvent::Failed("无法创建默认项目".to_string()),
            );
            return None;
        };
        self.refresh();
        self.emit(events, WorkspaceEvent::Changed);
        Some(id)
    }

    /// Ensure `pane` has a running terminal in `project_id`, returning its
    /// current screen snapshot and an optional [`SpawnedTerminal`] when a new
    /// PTY process was created and needs a watcher task.
    pub fn show_terminal(
        &mut self,
        pane: u64,
        project_id: i64,
        launch: &PaneLaunch,
        colors: impl FnOnce() -> TermColors,
    ) -> (Snapshot, Option<SpawnedTerminal>) {
        // A clean exit is still owned by its pane until the watcher reports
        // it. Switching projects in that gap must not start a replacement.
        if let Some(term_id) = self.pane_term.get(&pane).copied()
            && let Some(live) = self.terms.get(&term_id)
            && live.project == project_id
            && live.term.snapshot().spawn_error.is_none()
        {
            let term = live.term.clone();
            self.touch_terminal(term_id);
            term.wake_handled();
            return (term.snapshot(), None);
        }
        self.park_terminal(pane);
        let Some(path) = self.project(project_id).map(|project| project.path.clone()) else {
            return (Snapshot::blank("", ""), None);
        };
        // This pane was shown before: reattach its process and screen. Try
        // this before reclaiming, because a reattach starts no new process and
        // must not cost some other terminal its process — least of all its own.
        if let Some(term_id) = self.parked_terminal(project_id, pane) {
            let live = self.terms.get_mut(&term_id).unwrap();
            live.pane = Some(pane);
            live.parked_for = None;
            self.pane_term.insert(pane, term_id);
            self.touch_terminal(term_id);
            let term = self.terms[&term_id].term.clone();
            term.wake_handled();
            return (term.snapshot(), None);
        }
        self.reclaim_terminals();
        let spawn_path = resolve_launch_cwd(&path, launch);
        let (program, args, launch) = self.command(launch);
        let (term, spawned) = self.spawn(
            pane,
            project_id,
            &spawn_path,
            program,
            args,
            launch,
            colors(),
        );
        (term.snapshot(), Some(spawned))
    }

    /// Start a pane's process without drawing it, parked until its project is
    /// selected. Returns `(started_or_already_live, optional_spawned_watcher)`.
    pub fn prestart(
        &mut self,
        pane: u64,
        project_id: i64,
        launch: &PaneLaunch,
        colors: impl FnOnce() -> TermColors,
    ) -> (bool, Option<SpawnedTerminal>) {
        if self.pane_term.contains_key(&pane)
            || self
                .terms
                .values()
                .any(|live| live.parked_for == Some(pane) && live.project == project_id)
        {
            return (true, None);
        }
        let alive = self
            .terms
            .values()
            .filter(|live| !live.term.snapshot().exited)
            .count();
        if alive >= MAX_LIVE_TERMINALS {
            return (false, None);
        }
        let Some(path) = self.project(project_id).map(|project| project.path.clone()) else {
            return (false, None);
        };
        let spawn_path = resolve_launch_cwd(&path, launch);
        let (program, args, launch) = self.command(launch);
        let (_term, spawned) = self.spawn(
            pane,
            project_id,
            &spawn_path,
            program,
            args,
            launch,
            colors(),
        );
        let Some(term_id) = self.pane_term.remove(&pane) else {
            return (false, Some(spawned));
        };
        // `spawn` attached it; keeping it parked is the whole point.
        if let Some(live) = self.terms.get_mut(&term_id) {
            live.pane = None;
            live.parked_for = Some(pane);
            live.term.wake_handled();
        }
        self.touch_terminal(term_id);
        (true, Some(spawned))
    }

    /// Process one wake from terminal `term_id`: drain OSC notifications,
    /// titles, exits, and frame updates into `events`. Returns `true` if the
    /// watcher should keep listening, or `false` once the terminal is gone.
    pub fn drain_terminal(&mut self, term_id: u64, events: &mut Vec<WorkspaceEvent>) -> bool {
        let Some(live) = self.terms.get_mut(&term_id) else {
            return false;
        };
        let project_id = live.project;
        let term = live.term.clone();
        // Clear the wake gate *before* reading the snapshot and draining
        // notifications so any event published concurrently schedules a fresh
        // wake — even for hidden tabs or parked terminals that have no view.
        term.wake_handled();
        let snapshot = term.snapshot();
        let pane = live.pane;
        let owning_pane = pane.or(live.parked_for);
        let agent_pane = !live.launch.is_shell();
        let resume_failed = resume_failed(&live.launch, live.started);
        let mut pending_events = Vec::new();
        while let Some(notification) = term.take_notification() {
            // A session update travels as a notification but is not one:
            // authenticate it against the pane's random token so untrusted
            // terminal output cannot spoof it.
            if let Some(rest) = notification.body.strip_prefix(SESSION_PREFIX) {
                if let Some(pane) = owning_pane
                    && let Some(session) = authenticated_session(rest, term.session_token())
                {
                    pending_events.push(WorkspaceEvent::Session {
                        pane,
                        agent: notification.title.clone(),
                        session: session.to_string(),
                    });
                }
                continue;
            }
            // The status channel is silent too: the sidebar and pane chrome
            // read it, no banner is shown.
            if let Some(signal) = notification
                .body
                .strip_prefix(STATUS_PREFIX)
                .and_then(StatusSignal::parse)
            {
                if let Some(pane) = owning_pane {
                    pending_events.push(WorkspaceEvent::AgentStatus {
                        pane,
                        project: project_id,
                        agent: notification.title.clone(),
                        signal,
                    });
                }
                continue;
            }
            if let Some(rest) = notification.body.strip_prefix(TITLE_PREFIX) {
                let (is_prompt, raw) = match rest.strip_prefix(TITLE_PROMPT_PREFIX) {
                    Some(prompt) => (true, prompt),
                    None => (false, rest),
                };
                let cleaned = if is_prompt {
                    clean_reported_title(raw, true)
                } else {
                    clean_session_title(raw)
                };
                if let Some(pane) = owning_pane
                    && let Some(title) = cleaned
                {
                    pending_events.push(WorkspaceEvent::AgentTitle {
                        pane,
                        project: project_id,
                        agent: notification.title.clone(),
                        title,
                        is_prompt,
                    });
                }
                continue;
            }
            let now = Instant::now();
            if !live
                .last_notification
                .as_ref()
                .is_some_and(|(last, previous)| {
                    now.duration_since(*last) < Duration::from_secs(2) && previous == &notification
                })
            {
                live.last_notification = Some((now, notification.clone()));
                pending_events.push(WorkspaceEvent::Attention {
                    terminal: term_id,
                    project: project_id,
                    notification,
                });
            }
        }
        while let Some(status) = term.take_program_status() {
            if let Some(pane) = owning_pane {
                pending_events.push(WorkspaceEvent::ProgramStatus {
                    terminal: term_id,
                    pane,
                    project: project_id,
                    status,
                });
            }
        }
        if let Some(text) = term.take_clipboard_write() {
            pending_events.push(WorkspaceEvent::ClipboardWrite(text));
        }
        if let Some(title) = changed_pane_title(&live.last_title, &snapshot.title) {
            live.last_title = title.clone();
            if let Some(pane) = owning_pane {
                pending_events.push(WorkspaceEvent::PaneTitle {
                    pane,
                    project: project_id,
                    title,
                });
            }
        }
        let mut keep_watching = true;
        // A parked terminal that failed to spawn has no header to display the
        // error; drop it so it does not leak a slot.
        if pane.is_none() && snapshot.spawn_error.is_some() {
            self.drop_term(term_id);
            keep_watching = false;
        } else {
            // A clean shell death closes this pane; an agent death turns it
            // back into a shell. The project stays. Spawn failures keep the
            // visible pane so the header can show why.
            let shell_done = snapshot.exited && snapshot.spawn_error.is_none();
            if shell_done {
                self.drop_term(term_id);
                if let Some(pane) = owning_pane {
                    if agent_pane {
                        pending_events.push(WorkspaceEvent::AgentExited {
                            pane,
                            project: project_id,
                            resume_failed,
                        });
                    } else {
                        pending_events.push(WorkspaceEvent::PaneExited {
                            pane,
                            project: project_id,
                        });
                    }
                }
                keep_watching = false;
            } else if let Some(pane) = pane {
                pending_events.push(WorkspaceEvent::Frame(pane));
            }
        }
        for event in pending_events {
            self.emit(events, event);
        }
        keep_watching
    }

    /// Whether the process in `pane` was started as a shell rather than as an
    /// agent. `None` when the pane has no live process to inspect.
    pub fn pane_is_shell(&self, pane: u64) -> Option<bool> {
        self.live_for_pane(pane).map(|live| live.launch.is_shell())
    }

    /// The live terminal for `pane` when it is safe to type into it.
    ///
    /// A shell pane must never take programme input: text there would run as a
    /// command. `pane send` and `pane key` share this guard, so a key cannot be
    /// Live terminal for `pane` (agent or shell), used by authenticated remote
    /// user control where the user intentionally interacts with shell panes.
    pub fn live_terminal(&self, pane: u64) -> Result<Term, crate::control::ControlError> {
        use crate::control::ControlError;

        let Some(live) = self.live_for_pane(pane) else {
            return Err(ControlError::new(
                "paneGone",
                format!("pane {pane} is not running"),
            ));
        };
        let term = live.term.clone();
        // A spawn failure keeps the pane (the header shows why) but leaves the
        // terminal thread gone: typing there reports success and reaches
        // nobody.
        let snapshot = term.snapshot();
        if let Some(error) = &snapshot.spawn_error {
            return Err(ControlError::new(
                "paneGone",
                format!("pane {pane} did not start: {error}"),
            ));
        }
        if snapshot.exited {
            return Err(ControlError::new(
                "paneGone",
                format!("pane {pane} has exited"),
            ));
        }
        Ok(term)
    }

    /// used to type a command one character at a time.
    pub fn agent_terminal(&self, pane: u64) -> Result<Term, crate::control::ControlError> {
        use crate::control::ControlError;

        let Some(live) = self.live_for_pane(pane) else {
            return Err(ControlError::new(
                "paneGone",
                format!("pane {pane} is not running"),
            ));
        };
        if live.launch.is_shell() {
            return Err(ControlError::new(
                "notAgent",
                format!("pane {pane} is not an agent pane"),
            ));
        }
        self.live_terminal(pane)
    }

    /// Last shown OSC 0/2 title observed for `pane` (visible or parked).
    pub fn pane_title(&self, pane: u64) -> Option<String> {
        self.live_for_pane(pane).map(|live| live.last_title.clone())
    }

    /// Best-known working directory for `pane`: prefers an OSC 7 update when the
    /// terminal moved away from its launch directory, falling back to the live
    /// shell process's OS working directory (for shells without OSC 7) and then
    /// the snapshot's launch directory.
    pub fn pane_cwd(&self, pane: u64) -> Option<String> {
        let live = self.live_for_pane(pane)?;
        let snap_cwd = live.term.snapshot().cwd;
        if !snap_cwd.is_empty() && snap_cwd != live.launch_cwd {
            return Some(snap_cwd);
        }
        if let Some(pid) = live.term.child_pid()
            && let Some(os_cwd) = process_cwd(pid)
            && !os_cwd.is_empty()
        {
            return Some(os_cwd);
        }
        (!snap_cwd.is_empty()).then_some(snap_cwd)
    }

    /// Reassign a live (visible or parked) pane's terminal to `project_id`
    /// without restarting its PTY process.
    pub fn reattach_pane_project(&mut self, pane: u64, project_id: i64) {
        if let Some(term_id) = self.pane_term.get(&pane).copied()
            && let Some(live) = self.terms.get_mut(&term_id)
        {
            live.project = project_id;
            return;
        }
        for live in self.terms.values_mut() {
            if live.parked_for == Some(pane) {
                live.project = project_id;
            }
        }
    }

    pub fn upsert_agent_session(
        &self,
        project_id: i64,
        agent: &str,
        session_id: &str,
        cwd: &str,
        title: &str,
        trust: TitleTrust,
    ) {
        if !self.persistent {
            return;
        }
        let _ = self
            .store
            .upsert_agent_session(project_id, agent, session_id, cwd, title, trust);
    }

    pub fn update_agent_session_auto_title(
        &self,
        project_id: i64,
        agent: &str,
        session_id: &str,
        title: &str,
        trust: TitleTrust,
    ) {
        if !self.persistent {
            return;
        }
        let _ = self
            .store
            .update_agent_session_auto_title(project_id, agent, session_id, title, trust);
    }

    pub fn touch_agent_session(&self, project_id: i64, agent: &str, session_id: &str) {
        if !self.persistent {
            return;
        }
        let _ = self
            .store
            .touch_agent_session(project_id, agent, session_id);
    }

    pub fn set_agent_session_pinned(
        &self,
        project_id: i64,
        agent: &str,
        session_id: &str,
        pinned: bool,
    ) {
        let _ = self
            .store
            .set_agent_session_pinned(project_id, agent, session_id, pinned);
    }

    pub fn rename_agent_session(
        &self,
        project_id: i64,
        agent: &str,
        session_id: &str,
        title: &str,
    ) {
        let _ = self
            .store
            .rename_agent_session(project_id, agent, session_id, title);
    }

    pub fn delete_agent_session(&self, project_id: i64, agent: &str, session_id: &str) {
        let _ = self
            .store
            .delete_agent_session(project_id, agent, session_id);
    }

    /// Hide a session from the drawer without forgetting it.
    pub fn dismiss_agent_session(&self, project_id: i64, agent: &str, session_id: &str) {
        let _ = self
            .store
            .dismiss_agent_session(project_id, agent, session_id);
    }

    /// Import conversations found on disk by `history_scan`. Existing rows are
    /// left exactly as they are, so a scan never overwrites a rename, a pin, or
    /// a dismissal. Returns how many new rows appeared.
    pub fn import_agent_sessions(
        &self,
        project_id: i64,
        found: &[crate::agent::history_scan::DiscoveredSession],
    ) -> usize {
        if !self.persistent {
            return 0;
        }
        let mut imported = 0;
        for session in found {
            let inserted = self.store.import_agent_session(
                project_id,
                session.agent,
                &session.session_id,
                &session.cwd,
                &session.title,
                &session.last_active_at,
            );
            if inserted.is_ok_and(|rows| rows > 0) {
                imported += 1;
            }
        }
        imported
    }

    pub fn project_agent_sessions(&self, project_id: i64) -> Vec<AgentSessionRecord> {
        self.store
            .project_agent_sessions(project_id)
            .unwrap_or_default()
    }

    pub fn agent_session_including_dismissed(
        &self,
        project_id: i64,
        agent: &str,
        session_id: &str,
    ) -> Option<AgentSessionRecord> {
        self.store
            .agent_session_including_dismissed(project_id, agent, session_id)
            .ok()
            .flatten()
    }

    pub fn recent_agent_sessions(&self, limit: usize) -> Vec<AgentSessionRecord> {
        self.store.recent_agent_sessions(limit).unwrap_or_default()
    }

    /// Snapshot the current process table once so callers checking several
    /// panes do not spawn `/bin/ps` repeatedly on the UI thread.
    pub fn process_tree_snapshot() -> Option<String> {
        let output = std::process::Command::new("/bin/ps")
            .args(["-axo", "pid=,ppid=,command="])
            .output()
            .ok()?;
        output
            .status
            .success()
            .then(|| String::from_utf8_lossy(&output.stdout).into_owned())
    }

    /// Whether `program` (an executable file name) still runs below the shell
    /// shown in `pane`, evaluated against a previously captured `ps` snapshot.
    pub fn pane_runs_program_in(&self, pane: u64, program: &str, ps: &str) -> Option<bool> {
        let live = self.live_for_pane(pane)?;
        if !live.launch.is_shell() {
            return None;
        }
        Some(tree_runs(ps, live.term.child_pid()?, program))
    }

    /// Every live shell pane (visible or parked) paired with its root child PID.
    pub fn live_shell_panes(&self) -> Vec<(u64, u32)> {
        self.terms
            .values()
            .filter(|live| live.launch.is_shell())
            .filter_map(|live| {
                let pane = live.pane.or(live.parked_for)?;
                let pid = live.term.child_pid()?;
                Some((pane, pid))
            })
            .collect()
    }

    /// Inspect a single `ps` snapshot to detect which known agent (if any) is
    /// running below each shell pane. Intended for background threads.
    pub fn detect_shell_agents(shells: &[(u64, u32)]) -> Option<Vec<(u64, Option<String>)>> {
        if shells.is_empty() {
            return Some(Vec::new());
        }
        let ps = Self::process_tree_snapshot()?;
        let tree = ProcessTree::parse(&ps);
        let programs = agent_program_matchers();
        Some(
            shells
                .iter()
                .map(|&(pane, pid)| (pane, tree.detect_agent(pid, &programs)))
                .collect(),
        )
    }

    /// The live terminal a pane shows, or the one parked for it.
    fn live_for_pane(&self, pane: u64) -> Option<&LiveTerm> {
        if let Some(term_id) = self.pane_term.get(&pane) {
            return self.terms.get(term_id);
        }
        self.terms
            .values()
            .find(|live| live.parked_for == Some(pane))
    }

    /// The program and arguments for a pane's launch, falling back to the
    /// user's shell when the requested agent cannot run here.
    fn command(&self, launch: &PaneLaunch) -> (String, Vec<String>, PaneLaunch) {
        match launch.agent_command() {
            Some(AgentCommand { program, args, .. }) => (program, args, launch.clone()),
            None => {
                let (program, args) = crate::term::default_shell();
                (program, args, PaneLaunch::Shell)
            }
        }
    }

    /// Start `program` in `path` and remember it as `pane`'s process.
    #[allow(clippy::too_many_arguments)]
    fn spawn(
        &mut self,
        pane: u64,
        project_id: i64,
        path: &str,
        program: String,
        args: Vec<String>,
        launch: PaneLaunch,
        colors: TermColors,
    ) -> (Term, SpawnedTerminal) {
        let (term, wake) =
            Term::launch_in_pane(Some(pane), program, args, PathBuf::from(path), colors);
        let term_id = self.next_term;
        self.next_term += 1;
        self.terms.insert(
            term_id,
            LiveTerm {
                term: term.clone(),
                project: project_id,
                launch_cwd: path.to_string(),
                pane: Some(pane),
                parked_for: None,
                launch,
                started: Instant::now(),
                last_notification: None,
                last_title: String::new(),
            },
        );
        self.pane_term.insert(pane, term_id);
        self.touch_terminal(term_id);
        (term, SpawnedTerminal { term_id, wake })
    }

    /// A removed terminal or the terminal being read no longer needs attention.
    /// `focused_pane` is absent while the home window is inactive.
    pub fn notification_is_read(&self, terminal: u64, focused_pane: Option<u64>) -> bool {
        match self.terms.get(&terminal) {
            None => true,
            Some(live) => live.pane.is_some() && live.pane == focused_pane,
        }
    }

    /// Bring the exact terminal that sent a notification back into a pane.
    /// A parked process is reattached without restarting its agent.
    pub fn reveal_terminal(&mut self, terminal: u64) -> Option<(u64, i64)> {
        let live = self.terms.get(&terminal)?;
        let project = live.project;
        let pane = live.pane.or(live.parked_for)?;
        if live.pane.is_none() {
            self.park_terminal(pane);
            let live = self.terms.get_mut(&terminal)?;
            live.pane = Some(pane);
            live.parked_for = None;
            live.term.wake_handled();
            self.pane_term.insert(pane, terminal);
        }
        self.touch_terminal(terminal);
        Some((pane, project))
    }

    /// Push the UI theme's colors into every live terminal.
    pub fn set_terminal_colors(&self, colors: TermColors) {
        for live in self.terms.values() {
            live.term.set_colors(colors);
        }
    }

    fn shown_term(&self, pane: u64) -> Option<&LiveTerm> {
        self.terms.get(self.pane_term.get(&pane)?)
    }

    pub fn terminal_snapshot(&self, pane: u64) -> Option<Snapshot> {
        self.shown_term(pane).map(|live| live.term.snapshot())
    }

    /// What the terminal at `terminal` calls itself, for the notification
    /// title. Empty when the program set no title and no command is known.
    pub fn terminal_label(&self, terminal: u64) -> String {
        self.terms
            .get(&terminal)
            .map(|live| live.term.label())
            .unwrap_or_default()
    }

    /// Pane currently showing or owning `terminal`, if it is still live.
    pub fn terminal_pane(&self, terminal: u64) -> Option<u64> {
        self.terms
            .get(&terminal)
            .and_then(|live| live.pane.or(live.parked_for))
    }

    pub fn terminal_wake_handled(&self, pane: u64) {
        if let Some(live) = self.shown_term(pane) {
            live.term.wake_handled();
        }
    }

    pub fn terminal_key(&self, pane: u64, input: KeyInput) {
        if let Some(live) = self.shown_term(pane) {
            live.term.key(input);
        }
    }

    pub fn terminal_write(&self, pane: u64, bytes: impl Into<Vec<u8>>) {
        if let Some(live) = self.shown_term(pane) {
            live.term.write(bytes);
        }
    }

    pub fn terminal_paste(&self, pane: u64, text: impl Into<Vec<u8>>) {
        if let Some(live) = self.shown_term(pane) {
            live.term.paste(text);
        }
    }

    /// A handle to the pane's terminal, for work that must not run on the UI
    /// thread (the selection round trips block).
    pub fn terminal_handle(&self, pane: u64) -> Option<Term> {
        self.shown_term(pane).map(|live| live.term.clone())
    }

    pub fn terminal_mouse(&self, pane: u64, input: MouseInput) {
        if let Some(live) = self.shown_term(pane) {
            live.term.mouse(input);
        }
    }

    pub fn terminal_clear_selection(&self, pane: u64) {
        if let Some(live) = self.shown_term(pane) {
            live.term.clear_selection();
        }
    }

    pub fn terminal_search_set(&self, pane: u64, needle: &str) {
        if let Some(live) = self.shown_term(pane) {
            live.term.search_set(needle);
        }
    }

    pub fn terminal_search_step(&self, pane: u64, older: bool) {
        if let Some(live) = self.shown_term(pane) {
            live.term.search_step(older);
        }
    }

    pub fn terminal_search_clear(&self, pane: u64) {
        if let Some(live) = self.shown_term(pane) {
            live.term.search_clear();
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn terminal_scroll(
        &self,
        pane: u64,
        lines: isize,
        x: f32,
        y: f32,
        cell_w: f32,
        cell_h: f32,
        mods: MouseMods,
    ) {
        if let Some(live) = self.shown_term(pane) {
            live.term.scroll(lines, x, y, cell_w, cell_h, mods);
        }
    }

    /// Resize the visible terminal unless a remote client currently owns its
    /// viewport. Always records the latest desktop dimensions so detach
    /// restores the up-to-date desktop grid. Returns `true` when applied.
    pub fn terminal_resize(
        &mut self,
        pane: u64,
        cols: u16,
        rows: u16,
        cell_w: u32,
        cell_h: u32,
    ) -> bool {
        let Some(live) = self.shown_term(pane) else {
            return false;
        };
        live.term.set_desktop_size(cols, rows, cell_w, cell_h);
        if live.term.has_remote_viewport() {
            return false;
        }
        live.term.resize_desktop(cols, rows, cell_w, cell_h);
        true
    }

    /// Reclaim viewport ownership for the desktop after direct user interaction
    /// on a pane that may still have an attached remote client.
    pub fn reclaim_terminal_viewport(
        &mut self,
        pane: u64,
        cols: u16,
        rows: u16,
        cell_w: u32,
        cell_h: u32,
    ) -> bool {
        let Some(live) = self.shown_term(pane) else {
            return false;
        };
        live.term
            .reclaim_desktop_viewport(cols, rows, cell_w, cell_h)
    }

    /// A pane's terminal, whether the project is showing or the process is
    /// parked behind another project.
    pub fn terminal_for_pane(&self, pane: u64) -> Option<Term> {
        self.live_for_pane(pane).map(|live| live.term.clone())
    }

    /// Clear retained OSC 7501 status records for `pane`'s live terminal.
    pub fn reset_terminal_program_status(&self, pane: u64) {
        if let Some(live) = self.live_for_pane(pane) {
            live.term.reset_program_status();
        }
    }

    /// Stop the process shown in `pane`, and any process parked for that pane.
    pub fn drop_terminal(&mut self, pane: u64) {
        if let Some(term_id) = self.pane_term.remove(&pane) {
            self.drop_term(term_id);
        }
        let parked: Vec<u64> = self
            .terms
            .iter()
            .filter(|(_, live)| live.pane.is_none() && live.parked_for == Some(pane))
            .map(|(id, _)| *id)
            .collect();
        for id in parked {
            self.drop_term(id);
        }
    }

    /// Park the process `pane` shows so switching back reattaches it. Clean
    /// exits keep their owner until the watcher closes the pane.
    fn park_terminal(&mut self, pane: u64) {
        let Some(term_id) = self.pane_term.remove(&pane) else {
            return;
        };
        let Some(live) = self.terms.get_mut(&term_id) else {
            return;
        };
        live.pane = None;
        live.parked_for = Some(pane);
        live.term.wake_handled();
        if live.term.snapshot().spawn_error.is_some() {
            self.drop_term(term_id);
        }
    }

    /// Park a pane while its project is hidden from the window.
    pub fn hide_terminal(&mut self, pane: u64) {
        self.park_terminal(pane);
    }

    /// The hidden terminal owned by `pane`.
    #[doc(hidden)]
    pub fn parked_terminal(&self, project_id: i64, pane: u64) -> Option<u64> {
        self.term_lru.iter().rev().copied().find(|id| {
            self.terms.get(id).is_some_and(|live| {
                live.pane.is_none()
                    && live.project == project_id
                    && live.parked_for == Some(pane)
                    && live.term.snapshot().spawn_error.is_none()
            })
        })
    }

    /// Stop one terminal process and forget where it was shown.
    fn drop_term(&mut self, term_id: u64) {
        if let Some(live) = self.terms.remove(&term_id)
            && let Some(pane) = live.pane
            && self.pane_term.get(&pane) == Some(&term_id)
        {
            self.pane_term.remove(&pane);
        }
        self.term_lru.retain(|&id| id != term_id);
    }

    fn touch_terminal(&mut self, term_id: u64) {
        self.term_lru.retain(|&id| id != term_id);
        self.term_lru.push(term_id);
    }

    fn drop_project_terminals(&mut self, project_id: i64) {
        let terms: Vec<u64> = self
            .terms
            .iter()
            .filter(|(_, live)| live.project == project_id)
            .map(|(id, _)| *id)
            .collect();
        for id in terms {
            self.drop_term(id);
        }
    }

    /// Stop every live or parked terminal belonging to `project_id`.
    pub fn stop_project_terminals(&mut self, project_id: i64) {
        self.drop_project_terminals(project_id);
    }

    /// Whether any terminal process belonging to `project_id` is still running.
    pub fn project_has_live_terminals(&self, project_id: i64) -> bool {
        self.terms
            .values()
            .any(|live| live.project == project_id && !live.term.snapshot().exited)
    }

    /// Child PIDs of terminals belonging to `project_id`, captured before the
    /// terminals are torn down so callers can wait for the processes to exit.
    pub fn project_terminal_pids(&self, project_id: i64) -> Vec<u32> {
        self.terms
            .values()
            .filter(|live| live.project == project_id)
            .filter_map(|live| live.term.child_pid())
            .collect()
    }

    /// Stop parked processes until one more running process fits under the cap.
    ///
    /// Only parked terminals are candidates. Dropping a visible one would
    /// remove its pane's mapping and leave a pane that still believes it has a
    /// shell while nothing answers its input; the cap is soft when every
    /// running process is on screen.
    #[doc(hidden)]
    pub fn reclaim_terminals(&mut self) {
        // The watcher owns exit cleanup and must still report the pane to the
        // UI. Reclaiming it here would consume that exit before it is handled.
        let alive: Vec<u64> = self
            .term_lru
            .iter()
            .copied()
            .filter(|id| {
                self.terms
                    .get(id)
                    .is_some_and(|live| !live.term.snapshot().exited)
            })
            .collect();
        let parked: Vec<u64> = alive
            .iter()
            .copied()
            .filter(|id| self.terms.get(id).is_some_and(|live| live.pane.is_none()))
            .collect();
        for id in terminal_evictions(&parked, alive.len(), MAX_LIVE_TERMINALS) {
            self.drop_term(id);
        }
    }

    /// Create a fresh standalone project row rooted at the default terminal
    /// directory (`$HOME`), even if another project already uses that folder,
    /// so clicking `+` always opens an independent terminal right away.
    pub fn create_terminal_project(&mut self, events: &mut Vec<WorkspaceEvent>) -> Option<i64> {
        let dir = default_terminal_dir();
        let path = dir.to_string_lossy().into_owned();
        let name = directory_name(&dir);
        let id = match self.store.insert_project(&name, &path) {
            Ok(id) => id,
            Err(error) => {
                self.emit_failed(events, "新建终端失败", error);
                return None;
            }
        };
        self.refresh();
        self.emit(events, WorkspaceEvent::Changed);
        Some(id)
    }

    /// Add the folder at `path` as a project, named after the folder itself —
    /// or, when it already is one, return that project instead of inserting a
    /// duplicate row. Automatically attaches linked worktrees under their main
    /// repository in both orders (main first or worktree first).
    pub fn add_project(&mut self, path: &str, events: &mut Vec<WorkspaceEvent>) -> Option<i64> {
        let canonical = normalize_path(Path::new(path));
        if let Some(id) = project_for_path(&self.projects, &canonical) {
            let parent = self
                .worktree_repository_id(&canonical, events)
                .filter(|&pid| pid != id);
            let mut changed = false;
            if self.project(id).and_then(|p| p.parent_id) != parent
                && self.store.set_project_parent(id, parent).is_ok()
            {
                changed = true;
            }
            if self.reparent_worktrees_under(id, &canonical, None) {
                changed = true;
            }
            if changed {
                self.refresh();
                self.emit(events, WorkspaceEvent::Changed);
            }
            return Some(id);
        }
        let name = directory_name(&canonical);
        let path_str = canonical.to_string_lossy().into_owned();
        let inserted = match self.worktree_repository_id(&canonical, events) {
            Some(parent_id) => self.store.insert_worktree(parent_id, &name, &path_str),
            None => self.store.insert_project(&name, &path_str),
        };
        let id = match inserted {
            Ok(id) => id,
            Err(error) => {
                self.emit_failed(events, "添加项目失败", error);
                return None;
            }
        };
        let _ = self.reparent_worktrees_under(id, &canonical, None);
        self.refresh();
        self.emit(events, WorkspaceEvent::Changed);
        Some(id)
    }

    /// When `checkout` is a linked git worktree, return the id of the project
    /// row for its main repository, inserting a dormant row when the repository
    /// is not in the workspace yet. Worktrees therefore always have a group
    /// header, even when the main checkout has never been opened.
    fn worktree_repository_id(
        &mut self,
        checkout: &Path,
        events: &mut Vec<WorkspaceEvent>,
    ) -> Option<i64> {
        let main = worktree_parent_root(checkout)?;
        if let Some(id) = project_for_path(&self.projects, &main) {
            return Some(id);
        }
        let name = directory_name(&main);
        let path = main.to_string_lossy().into_owned();
        match self.store.insert_project(&name, &path) {
            Ok(id) => {
                self.refresh();
                Some(id)
            }
            Err(error) => {
                self.emit_failed(events, "添加仓库失败", error);
                None
            }
        }
    }

    /// Add a worktree row below the project it was created from. The
    /// directory already exists; this only makes it visible as a project of
    /// its own.
    pub fn add_worktree(
        &mut self,
        parent_id: i64,
        name: &str,
        path: &str,
        events: &mut Vec<WorkspaceEvent>,
    ) -> Option<i64> {
        if !self.projects.iter().any(|project| project.id == parent_id) {
            return None;
        }
        let id = match self.store.insert_worktree(parent_id, name, path) {
            Ok(id) => id,
            Err(error) => {
                self.emit_failed(events, "添加 worktree 失败", error);
                return None;
            }
        };
        self.refresh();
        self.emit(events, WorkspaceEvent::Changed);
        Some(id)
    }

    /// The project that already points at `path`, if any.
    pub fn project_by_path(&self, path: &Path) -> Option<i64> {
        project_for_path(&self.projects, path)
    }

    /// Bind a freshly opened (unbound) terminal project to `cwd` once.
    ///
    /// The user opened a terminal first (`+`) and has now moved it into a
    /// directory. Inside a git checkout the target is the checkout root; a
    /// linked worktree is grouped under a repository row (created dormant when
    /// missing). When the target already has a project, the caller migrates its
    /// tab there instead and drops the temporary source row when nothing
    /// depends on it. Staying in the default terminal directory (or a directory
    /// resolving to the same project path) returns `None`, so the project stays
    /// unbound.
    ///
    /// Callers must only invoke this for unbound projects: once bound, a
    /// project's name, path, and parent never change because a terminal `cd`ed.
    pub fn bind_project_directory(
        &mut self,
        project_id: i64,
        cwd: &str,
        events: &mut Vec<WorkspaceEvent>,
    ) -> Option<ProjectDirSync> {
        let cwd = Path::new(cwd.trim());
        if !cwd.is_absolute() || !cwd.is_dir() {
            return None;
        }
        let canonical_cwd = cwd.canonicalize().ok()?;
        if canonical_cwd == default_terminal_dir() {
            return None;
        }
        let source = self.project(project_id)?.clone();
        let source_path = normalize_path(Path::new(&source.path));
        let target_path = match git_worktree_root(&canonical_cwd) {
            Some(root) => root,
            None => canonical_cwd,
        };
        if source_path == target_path {
            // Still rooted at the project's own directory. When that directory
            // is the default terminal dir and is itself a git checkout (for
            // example dotfiles at `$HOME`), the shell has moved inside it;
            // finish binding once so it stops following cwd forever.
            return (source_path == default_terminal_dir()).then_some(ProjectDirSync::Updated {
                id: project_id,
                path_changed: false,
            });
        }

        let target_name = directory_name(&target_path);
        let target_path_str = target_path.to_string_lossy().into_owned();
        let existing_target = self
            .projects
            .iter()
            .find(|p| p.id != project_id && normalize_path(Path::new(&p.path)) == target_path)
            .map(|p| p.id);
        // If the source project already *is* the main checkout a linked
        // worktree belongs to (e.g. `$HOME` is a repository), the source stays
        // as the repository row and the worktree becomes a child project.
        let linked_parent = worktree_parent_root(&target_path);
        let source_is_repository = linked_parent.as_deref() == Some(source_path.as_path());

        if let Some(target_id) = existing_target {
            let desired_parent = self
                .worktree_repository_id(&target_path, events)
                .filter(|&pid| pid != target_id && (pid != project_id || source_is_repository));
            if self.project(target_id).and_then(|p| p.parent_id) != desired_parent {
                let _ = self.store.set_project_parent(target_id, desired_parent);
            }
            if !source_is_repository {
                let _ = self.store.move_agent_sessions(project_id, target_id);
            }
            let _ = self.reparent_worktrees_under(
                target_id,
                &target_path,
                (!source_is_repository).then_some(project_id),
            );
            let removed_source =
                !source_is_repository && self.store.delete_project_row(project_id).is_ok();
            self.refresh();
            self.emit(events, WorkspaceEvent::Changed);
            return Some(ProjectDirSync::Migrate {
                target_id,
                removed_source,
            });
        }

        if source_is_repository {
            let target_id =
                match self
                    .store
                    .insert_worktree(project_id, &target_name, &target_path_str)
                {
                    Ok(id) => id,
                    Err(error) => {
                        self.emit_failed(events, "添加 worktree 失败", error);
                        return None;
                    }
                };
            let _ = self.reparent_worktrees_under(target_id, &target_path, None);
            self.refresh();
            self.emit(events, WorkspaceEvent::Changed);
            return Some(ProjectDirSync::Migrate {
                target_id,
                removed_source: false,
            });
        }

        // No existing project: rebind the temporary `+` row in place. Its
        // sessions (if an agent ran before `cd`) stay attached to the same
        // project id, leaving no ghost `$HOME` row behind.
        let desired_parent = self
            .worktree_repository_id(&target_path, events)
            .filter(|&pid| pid != project_id);
        if let Err(error) =
            self.store
                .update_project(project_id, &target_name, &target_path_str, desired_parent)
        {
            self.emit_failed(events, "更新项目目录失败", error);
            return None;
        }
        let _ = self.reparent_worktrees_under(project_id, &target_path, None);
        self.refresh();
        self.emit(events, WorkspaceEvent::Changed);
        Some(ProjectDirSync::Updated {
            id: project_id,
            path_changed: true,
        })
    }

    /// Attach any existing top-level linked worktrees whose main checkout is
    /// `main_root` below `main_id`.
    fn reparent_worktrees_under(
        &self,
        main_id: i64,
        main_root: &Path,
        skip_id: Option<i64>,
    ) -> bool {
        let mut changed = false;
        for project in &self.projects {
            if project.id == main_id || skip_id == Some(project.id) {
                continue;
            }
            let already_attached = project
                .parent_id
                .is_some_and(|pid| pid == main_id || self.projects.iter().any(|p| p.id == pid));
            if already_attached {
                continue;
            }
            let Some(parent_root) = worktree_parent_root(Path::new(&project.path)) else {
                continue;
            };
            if parent_root == main_root
                && self
                    .store
                    .set_project_parent(project.id, Some(main_id))
                    .is_ok()
            {
                changed = true;
            }
        }
        changed
    }

    /// Move `project_id` before or after `target_id` when both share the same
    /// parent (top-level rows, or worktrees under the same repository). Rows
    /// from different parents never exchange places. The resulting tree
    /// preorder is persisted so the sidebar keeps the manual order.
    pub fn move_project(
        &mut self,
        project_id: i64,
        target_id: i64,
        after: bool,
        events: &mut Vec<WorkspaceEvent>,
    ) {
        if project_id == target_id {
            return;
        }
        let Some(source) = self.project(project_id).cloned() else {
            return;
        };
        let Some(target) = self.project(target_id).cloned() else {
            return;
        };
        let parent_of = |project: &Project| {
            project.parent_id.filter(|parent| {
                *parent != project.id && self.projects.iter().any(|other| other.id == *parent)
            })
        };
        let parent = parent_of(&source);
        if parent != parent_of(&target) {
            return;
        }
        let mut siblings: Vec<i64> = self
            .projects
            .iter()
            .filter(|project| project.id != project_id && parent_of(project) == parent)
            .map(|project| project.id)
            .collect();
        let Some(target_position) = siblings.iter().position(|&id| id == target_id) else {
            return;
        };
        siblings.insert(target_position + usize::from(after), project_id);

        // Children lists in current order, with the moved sibling list applied.
        let mut children_of: HashMap<Option<i64>, Vec<i64>> = HashMap::new();
        for project in &self.projects {
            children_of
                .entry(parent_of(project))
                .or_default()
                .push(project.id);
        }
        children_of.insert(parent, siblings);

        let mut ordered = Vec::with_capacity(self.projects.len());
        let mut visited = HashSet::with_capacity(self.projects.len());
        let mut stack: Vec<i64> = children_of
            .get(&None)
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .rev()
            .collect();
        while let Some(id) = stack.pop() {
            if !visited.insert(id) {
                continue;
            }
            ordered.push(id);
            if let Some(children) = children_of.get(&Some(id)) {
                for child in children.iter().rev() {
                    stack.push(*child);
                }
            }
        }
        // Defensive fallback for cycles or rows not reachable from top level.
        for project in &self.projects {
            if visited.insert(project.id) {
                ordered.push(project.id);
            }
        }
        if let Err(error) = self.store.reorder_projects(&ordered) {
            self.emit_failed(events, "保存项目排序失败", error);
            return;
        }
        self.refresh();
        self.emit(events, WorkspaceEvent::Changed);
    }

    /// Attach a worktree that already exists on disk. Returns the project
    /// that owns the path when it was opened before, so picking it again
    /// selects the existing row instead of inserting a duplicate.
    pub fn open_worktree(
        &mut self,
        parent_id: i64,
        name: &str,
        path: &str,
        events: &mut Vec<WorkspaceEvent>,
    ) -> Option<i64> {
        if let Some(existing) = project_for_path(&self.projects, Path::new(path)) {
            if worktree_parent_root(Path::new(path)).is_some() {
                let desired_parent = self
                    .worktree_repository_id(Path::new(path), events)
                    .or(Some(parent_id))
                    .filter(|&pid| pid != existing);
                if desired_parent.is_some()
                    && self.project(existing).and_then(|p| p.parent_id) != desired_parent
                    && self
                        .store
                        .set_project_parent(existing, desired_parent)
                        .is_ok()
                {
                    self.refresh();
                    self.emit(events, WorkspaceEvent::Changed);
                }
            }
            return Some(existing);
        }
        self.add_worktree(parent_id, name, path, events)
    }

    /// A project and every worktree below it. Deleting the project removes
    /// all of these rows, so the caller must clean up each one.
    pub fn project_tree_ids(&self, project_id: i64) -> Vec<i64> {
        let mut ids = vec![project_id];
        let mut index = 0;
        while index < ids.len() {
            let parent = ids[index];
            for project in &self.projects {
                if project.parent_id == Some(parent) && !ids.contains(&project.id) {
                    ids.push(project.id);
                }
            }
            index += 1;
        }
        ids
    }

    /// Rename a project without moving it.
    pub fn rename_project(
        &mut self,
        project_id: i64,
        name: String,
        events: &mut Vec<WorkspaceEvent>,
    ) {
        if let Err(error) = self.store.rename_project(project_id, &name) {
            self.emit_failed(events, "重命名项目失败", error);
            return;
        }
        self.refresh();
        self.emit(events, WorkspaceEvent::Changed);
    }

    /// Delete a project and its worktrees. Terminals are stopped only after
    /// the rows are gone, so a failed write leaves the workspace untouched.
    pub fn delete_project(
        &mut self,
        project_id: i64,
        events: &mut Vec<WorkspaceEvent>,
    ) -> Result<(), DeleteProjectError> {
        let removed = self.project_tree_ids(project_id);
        if let Err(error) = self.store.delete_project(project_id) {
            let message = error.to_string();
            self.emit_failed(events, "删除项目失败", &message);
            return Err(DeleteProjectError(message));
        }
        for id in removed {
            self.drop_project_terminals(id);
        }
        self.refresh();
        self.emit(events, WorkspaceEvent::Changed);
        Ok(())
    }
}

fn normalize_path(path: &Path) -> PathBuf {
    path.canonicalize().unwrap_or_else(|_| path.to_path_buf())
}

/// The project that already points at `path`, comparing canonical paths so a
/// worktree opened through a symlink or a relative path does not become a
/// duplicate row.
fn project_for_path(projects: &[Project], path: &Path) -> Option<i64> {
    let wanted = normalize_path(path);
    projects
        .iter()
        .find(|project| normalize_path(Path::new(&project.path)) == wanted)
        .map(|project| project.id)
}

/// The nearest ancestor of `path` that holds a `.git` entry: the checkout a
/// terminal is working in, even when it sits in a subdirectory.
fn git_worktree_root(path: &Path) -> Option<PathBuf> {
    let mut current = Some(path);
    for _ in 0..64 {
        let dir = current?;
        if dir.join(".git").exists() {
            return Some(dir.to_path_buf());
        }
        current = dir.parent().filter(|parent| *parent != dir);
    }
    None
}

/// The main checkout a linked worktree belongs to, when `root` is one.
///
/// A linked worktree has a `.git` file (`gitdir: <main>/.git/worktrees/<name>`)
/// instead of a `.git` directory, which names the repository it came from.
fn worktree_parent_root(root: &Path) -> Option<PathBuf> {
    let dot_git = root.join(".git");
    if !dot_git.is_file() {
        return None;
    }
    let text = std::fs::read_to_string(dot_git).ok()?;
    let gitdir = text
        .lines()
        .find_map(|line| line.strip_prefix("gitdir:"))?
        .trim();
    let gitdir = PathBuf::from(gitdir);
    let gitdir = if gitdir.is_absolute() {
        gitdir
    } else {
        root.join(gitdir)
    };
    let gitdir = gitdir.canonicalize().ok()?;
    let separator = std::path::MAIN_SEPARATOR;
    let text = gitdir.to_string_lossy();
    // A normal repository keeps worktree metadata in `<repo>/.git/worktrees`;
    // a bare clone with a hidden `<project>/.bare` uses `<project>/.bare/worktrees`.
    // For the hidden bare layout the project directory (the folder holding
    // `.bare`) is the repository row's path, so opening it starts a shell in a
    // real directory instead of inside the bare metadata directory.
    let end = text
        .find(&format!("{separator}.git{separator}worktrees{separator}"))
        .or_else(|| text.find(&format!("{separator}.bare{separator}worktrees{separator}")))?;
    let main = PathBuf::from(&text[..end]);
    main.canonicalize().ok()
}

/// The name a project gets from its directory.
fn directory_name(dir: &Path) -> String {
    dir.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| dir.to_string_lossy().into_owned())
}

/// Default working directory for a newly created terminal project: prefers
/// `$HOME`, falling back to [`first_run_dir`].
fn default_terminal_dir() -> PathBuf {
    let dir = std::env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|dir| dir.is_dir())
        .unwrap_or_else(first_run_dir);
    normalize_path(&dir)
}

/// The directory a first-run project opens in.
///
/// `current_dir()` alone is not enough on macOS: a Finder-launched `.app`
/// starts with `/` as its working directory, and opening the first project
/// there would put its shell at the filesystem root. Fall back to the home
/// directory instead.
fn first_run_dir() -> PathBuf {
    first_run_dir_from(
        std::env::current_dir().ok(),
        std::env::var_os("HOME").map(PathBuf::from),
    )
}

fn first_run_dir_from(cwd: Option<PathBuf>, home: Option<PathBuf>) -> PathBuf {
    cwd.filter(|dir| dir.as_path() != Path::new("/"))
        .or(home)
        .unwrap_or_else(|| PathBuf::from("/"))
}

/// The project name a first-run directory gets: its own folder name.
fn project_name(dir: &Path) -> String {
    dir.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| "kumu".to_string())
}

/// Insert the first-run project, or return `None` when the row cannot be
/// written.
fn insert_bootstrap_project(store: &Store) -> Option<i64> {
    let dir = first_run_dir();
    let path = dir.to_string_lossy().into_owned();
    store.insert_project(&project_name(&dir), &path).ok()
}

/// Which parked terminals to stop so one more process fits under `cap`, least
/// recently shown first. `order` holds only parked terminals; `alive` is every
/// running process, including those a pane shows. Returning nothing is correct
/// when no parked terminal is left: the cap is soft rather than letting a
/// visible pane lose its process.
fn terminal_evictions(order: &[u64], alive: usize, cap: usize) -> Vec<u64> {
    let needed = (alive + 1).saturating_sub(cap);
    order.iter().copied().take(needed).collect()
}

/// Whether `command` (from `ps -o command=`) executes `program` directly or
/// through a scripting runtime (`node`, `bun`, `deno`, `python`, `sh`, `env`).
/// Matching only the command's executable / script entrypoint avoids false
/// positives like `vim codex` or `grep claude notes.txt`.
fn command_runs_program(command: &str, program: &str) -> bool {
    let mut tokens = command.split_whitespace();
    let Some(first) = tokens.next() else {
        return false;
    };
    let matches_token = |token: &str| {
        let path = Path::new(token);
        path.file_name().and_then(|n| n.to_str()) == Some(program)
            || path.file_stem().and_then(|n| n.to_str()) == Some(program)
    };
    if Path::new(first).file_name().and_then(|n| n.to_str()) == Some(program) {
        return true;
    }
    let runtime = Path::new(first)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("");
    let is_runtime = matches!(
        runtime,
        "node" | "bun" | "deno" | "python" | "python3" | "sh" | "bash" | "zsh" | "env"
    );
    if !is_runtime {
        return false;
    }
    // Skip runtime flags (`--experimental-...`, `-e`, `FOO=bar` for `env`) to
    // inspect the script/program token.
    for token in tokens {
        if token.starts_with('-') || (runtime == "env" && token.contains('=')) {
            continue;
        }
        return matches_token(token);
    }
    false
}

/// Parsed `ps -axo pid=,ppid=,command=` table for reuse across multiple panes.
struct ProcessTree<'a> {
    children: HashMap<u32, Vec<u32>>,
    commands: HashMap<u32, &'a str>,
}

impl<'a> ProcessTree<'a> {
    fn parse(ps: &'a str) -> Self {
        let mut children: HashMap<u32, Vec<u32>> = HashMap::new();
        let mut commands: HashMap<u32, &'a str> = HashMap::new();
        for line in ps.lines() {
            let Some((pid, rest)) = line.trim().split_once(' ') else {
                continue;
            };
            let Ok(pid) = pid.parse::<u32>() else {
                continue;
            };
            let Some((ppid, command)) = rest.trim_start().split_once(' ') else {
                continue;
            };
            let Ok(ppid) = ppid.parse::<u32>() else {
                continue;
            };
            children.entry(ppid).or_default().push(pid);
            commands.insert(pid, command.trim());
        }
        Self { children, commands }
    }

    /// Return the first descendant command matching `predicate` below `root`.
    fn find_descendant<T>(
        &self,
        root: u32,
        mut predicate: impl FnMut(&str) -> Option<T>,
    ) -> Option<T> {
        // Start below the root: the shell itself is never the agent, even if the
        // program name happens to match its own.
        let mut stack: Vec<u32> = self.children.get(&root).cloned().unwrap_or_default();
        let mut seen = HashSet::new();
        while let Some(pid) = stack.pop() {
            if !seen.insert(pid) {
                continue;
            }
            if let Some(command) = self.commands.get(&pid)
                && let Some(found) = predicate(command)
            {
                return Some(found);
            }
            stack.extend(self.children.get(&pid).into_iter().flatten().copied());
        }
        None
    }

    fn runs_program(&self, root: u32, program: &str) -> bool {
        self.find_descendant(root, |command| {
            command_runs_program(command, program).then_some(())
        })
        .is_some()
    }

    fn detect_agent(&self, root: u32, matchers: &[(&'static str, Vec<String>)]) -> Option<String> {
        self.find_descendant(root, |command| {
            matchers.iter().find_map(|(id, programs)| {
                programs
                    .iter()
                    .any(|program| command_runs_program(command, program))
                    .then(|| (*id).to_string())
            })
        })
    }
}

/// Executable names that identify each registered agent in a `ps` listing.
/// Generic names like `agent` (Cursor's `~/.local/bin/agent` symlink) are
/// skipped so unrelated binaries are never misclassified.
fn agent_program_matchers() -> Vec<(&'static str, Vec<String>)> {
    crate::agent::AGENTS
        .iter()
        .map(|def| {
            let mut names = Vec::new();
            if let Some(exe) = crate::agent::executable(def.id)
                && let Some(name) = Path::new(&exe).file_name().and_then(|n| n.to_str())
                && name != "agent"
            {
                names.push(name.to_string());
            }
            if def.id == "cursor" && !names.iter().any(|n| n == "cursor-agent") {
                names.push("cursor-agent".to_string());
            }
            (def.id, names)
        })
        .filter(|(_, names)| !names.is_empty())
        .collect()
}

fn tree_runs(ps: &str, root: u32, program: &str) -> bool {
    ProcessTree::parse(ps).runs_program(root, program)
}

/// Prefer `launch.cwd` when it names an existing directory on disk; fall back
/// to `project_path` if the subdirectory was moved or removed.
pub(crate) fn resolve_launch_cwd(project_path: &str, launch: &PaneLaunch) -> String {
    if let Some(dir) = launch.cwd_override()
        && Path::new(dir).is_dir()
    {
        return dir.to_string();
    }
    project_path.to_string()
}

#[cfg(target_os = "macos")]
fn process_cwd(pid: u32) -> Option<String> {
    use std::ffi::CStr;
    use std::mem::{MaybeUninit, size_of};

    let mut info = MaybeUninit::<libc::proc_vnodepathinfo>::zeroed();
    let expected = size_of::<libc::proc_vnodepathinfo>() as libc::c_int;
    // SAFETY: `info` points to writable stack storage of exact size `expected`
    // for `PROC_PIDVNODEPATHINFO`; return value is checked before reading.
    let ret = unsafe {
        libc::proc_pidinfo(
            pid as libc::c_int,
            libc::PROC_PIDVNODEPATHINFO,
            0,
            info.as_mut_ptr().cast(),
            expected,
        )
    };
    if ret != expected {
        return None;
    }
    // SAFETY: `proc_pidinfo` returned `expected` bytes, initializing `info`.
    let info = unsafe { info.assume_init() };
    // SAFETY: `vip_path` is a NUL-terminated buffer populated by XNU.
    let cstr = unsafe { CStr::from_ptr(info.pvi_cdir.vip_path.as_ptr().cast()) };
    let text = cstr.to_str().ok()?.trim();
    (!text.is_empty()).then(|| text.to_string())
}

#[cfg(not(target_os = "macos"))]
fn process_cwd(_pid: u32) -> Option<String> {
    None
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};
    use std::time::{Duration, Instant};

    use super::{LiveTerm, ProjectDirSync, WorkspaceCore, first_run_dir_from, terminal_evictions};
    use crate::agent::launch::PaneLaunch;
    use crate::db::Project;

    #[test]
    fn only_an_immediately_failed_resume_gets_a_fresh_retry() {
        let now = Instant::now();
        let resumed = PaneLaunch::resume_agent("codex", "abc", None);
        assert!(super::resume_failed(&resumed, now));
        assert!(!super::resume_failed(
            &resumed,
            now - Duration::from_secs(10)
        ));
        let fresh = PaneLaunch::new_agent("codex");
        assert!(!super::resume_failed(&fresh, now));
        assert!(!super::resume_failed(&PaneLaunch::Shell, now));
    }

    fn project(id: i64, path: &str) -> Project {
        Project {
            id,
            name: format!("project-{id}"),
            path: path.into(),
            parent_id: None,
        }
    }

    fn test_dir(tag: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("kumu-auto-project-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create test directory");
        dir
    }

    #[test]
    fn bind_project_directory_resolves_git_root_and_plain_folders() {
        let dir = test_dir("bind-git-and-plain");
        let home = dir.join("home");
        let repo = dir.join("repo");
        let sub = repo.join("src/deep");
        let notes = dir.join("notes");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::create_dir_all(&notes).unwrap();

        let mut core = WorkspaceCore::in_memory();
        let mut events = Vec::new();
        let id = core
            .add_project(home.to_str().unwrap(), &mut events)
            .expect("initial project");

        // Staying at the project's own path leaves it unbound.
        assert_eq!(
            core.bind_project_directory(id, home.to_str().unwrap(), &mut events),
            None
        );

        // Moving into a subdirectory inside a git repo binds to the repo root.
        assert_eq!(
            core.bind_project_directory(id, sub.to_str().unwrap(), &mut events),
            Some(ProjectDirSync::Updated {
                id,
                path_changed: true,
            })
        );
        let updated = core.project(id).expect("updated project");
        assert_eq!(updated.name, "repo");
        assert_eq!(Path::new(&updated.path), repo.canonicalize().unwrap());
        assert_eq!(updated.parent_id, None);

        // A plain non-git folder uses that folder's own name and path.
        let temp = core
            .create_terminal_project(&mut events)
            .expect("fresh terminal project");
        assert_eq!(
            core.bind_project_directory(temp, notes.to_str().unwrap(), &mut events),
            Some(ProjectDirSync::Updated {
                id: temp,
                path_changed: true,
            })
        );
        let updated = core.project(temp).expect("plain project");
        assert_eq!(updated.name, "notes");
        assert_eq!(Path::new(&updated.path), notes.canonicalize().unwrap());
        assert_eq!(updated.parent_id, None);

        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn bind_project_directory_nests_worktrees_and_merges_existing_projects() {
        let dir = test_dir("bind-worktree-orders");
        let main = dir.join("kumu");
        let gitdir = main.join(".git/worktrees/feat");
        let worktree = dir.join("kumu-feat");
        std::fs::create_dir_all(&gitdir).unwrap();
        std::fs::create_dir_all(worktree.join("src")).unwrap();
        std::fs::write(
            worktree.join(".git"),
            format!("gitdir: {}\n", gitdir.display()),
        )
        .unwrap();

        let mut core = WorkspaceCore::in_memory();
        let mut events = Vec::new();

        // Binding a fresh terminal into a linked worktree creates a dormant
        // repository row above it.
        let temp = core
            .create_terminal_project(&mut events)
            .expect("fresh terminal project");
        assert_eq!(
            core.bind_project_directory(temp, worktree.join("src").to_str().unwrap(), &mut events),
            Some(ProjectDirSync::Updated {
                id: temp,
                path_changed: true,
            })
        );
        let repo_id = core.project_by_path(&main).expect("repository row");
        let bound = core.project(temp).expect("bound worktree");
        assert_eq!(bound.name, "kumu-feat");
        assert_eq!(bound.parent_id, Some(repo_id));
        assert!(core.is_project_worktree(temp));

        // Opening the main checkout later reuses that row instead of duplicating it.
        assert_eq!(
            core.add_project(main.to_str().unwrap(), &mut events),
            Some(repo_id)
        );
        assert_eq!(
            core.projects().iter().filter(|p| p.id == repo_id).count(),
            1
        );

        // Binding another fresh terminal into the main checkout migrates into
        // the existing project and drops the temporary source row.
        let temp2 = core
            .create_terminal_project(&mut events)
            .expect("fresh terminal project");
        assert_eq!(
            core.bind_project_directory(temp2, main.to_str().unwrap(), &mut events),
            Some(ProjectDirSync::Migrate {
                target_id: repo_id,
                removed_source: true,
            })
        );
        assert!(core.project(temp2).is_none());

        // The same works for an existing worktree project.
        let temp3 = core
            .create_terminal_project(&mut events)
            .expect("fresh terminal project");
        assert_eq!(
            core.bind_project_directory(temp3, worktree.to_str().unwrap(), &mut events),
            Some(ProjectDirSync::Migrate {
                target_id: temp,
                removed_source: true,
            })
        );
        assert!(core.project(temp3).is_none());
        assert!(core.project(temp).is_some());

        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn adding_a_worktree_folder_creates_its_dormant_repository_row() {
        let dir = test_dir("add-worktree-folder");
        let main = dir.join("kumu");
        let gitdir = main.join(".git/worktrees/feat");
        let worktree = dir.join("kumu-feat");
        std::fs::create_dir_all(&gitdir).unwrap();
        std::fs::create_dir_all(&worktree).unwrap();
        std::fs::write(
            worktree.join(".git"),
            format!("gitdir: {}\n", gitdir.display()),
        )
        .unwrap();

        let mut core = WorkspaceCore::in_memory();
        let mut events = Vec::new();
        let worktree_id = core
            .add_project(worktree.to_str().unwrap(), &mut events)
            .expect("worktree project");
        let repo_id = core.project_by_path(&main).expect("repository row");
        assert_eq!(core.project(repo_id).unwrap().name, "kumu");
        assert_eq!(core.project(worktree_id).unwrap().parent_id, Some(repo_id));

        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn move_project_reorders_siblings_and_ignores_cross_parent() {
        let dir = test_dir("move-project");
        let p1_dir = dir.join("p1");
        let p2_dir = dir.join("p2");
        let repo_dir = dir.join("repo");
        for path in [&p1_dir, &p2_dir, &repo_dir] {
            std::fs::create_dir_all(path).unwrap();
        }
        let mut core = WorkspaceCore::in_memory();
        let mut events = Vec::new();
        let p1 = core
            .add_project(p1_dir.to_str().unwrap(), &mut events)
            .unwrap();
        let p2 = core
            .add_project(p2_dir.to_str().unwrap(), &mut events)
            .unwrap();
        let repo = core
            .add_project(repo_dir.to_str().unwrap(), &mut events)
            .unwrap();
        let wt1 = core
            .add_worktree(
                repo,
                "wt1",
                dir.join("repo-wt1").to_str().unwrap(),
                &mut events,
            )
            .unwrap();
        let wt2 = core
            .add_worktree(
                repo,
                "wt2",
                dir.join("repo-wt2").to_str().unwrap(),
                &mut events,
            )
            .unwrap();
        let ids = |core: &WorkspaceCore| -> Vec<i64> {
            core.projects().iter().map(|project| project.id).collect()
        };
        assert_eq!(ids(&core), vec![p1, p2, repo, wt1, wt2]);

        // Reordering worktrees keeps them under their repository.
        core.move_project(wt2, wt1, false, &mut events);
        assert_eq!(ids(&core), vec![p1, p2, repo, wt2, wt1]);

        // Moving a repository row moves its whole group together.
        core.move_project(repo, p1, true, &mut events);
        assert_eq!(ids(&core), vec![p1, repo, wt2, wt1, p2]);

        // A worktree cannot be dropped among top-level projects.
        core.move_project(wt1, p1, true, &mut events);
        assert_eq!(ids(&core), vec![p1, repo, wt2, wt1, p2]);

        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn binding_unbound_project_keeps_sessions_without_ghost_row() {
        let dir = test_dir("bind-sessions");
        let project = dir.join("project");
        let other = dir.join("other");
        std::fs::create_dir_all(&project).unwrap();
        std::fs::create_dir_all(&other).unwrap();
        let mut core = WorkspaceCore::in_memory();
        let mut events = Vec::new();

        let temp = core.create_terminal_project(&mut events).unwrap();
        core.store
            .upsert_agent_session(
                temp,
                "claude",
                "sess-1",
                "/tmp",
                "one",
                crate::db::TitleTrust::High,
            )
            .unwrap();
        assert_eq!(
            core.bind_project_directory(temp, project.to_str().unwrap(), &mut events),
            Some(ProjectDirSync::Updated {
                id: temp,
                path_changed: true,
            })
        );
        assert_eq!(core.projects().len(), 1);
        assert_eq!(core.project(temp).unwrap().name, "project");
        assert_eq!(core.project_agent_sessions(temp).len(), 1);

        let existing = core
            .add_project(other.to_str().unwrap(), &mut events)
            .unwrap();
        let temp2 = core.create_terminal_project(&mut events).unwrap();
        core.store
            .upsert_agent_session(
                temp2,
                "claude",
                "sess-2",
                "/tmp",
                "two",
                crate::db::TitleTrust::High,
            )
            .unwrap();
        assert_eq!(
            core.bind_project_directory(temp2, other.to_str().unwrap(), &mut events),
            Some(ProjectDirSync::Migrate {
                target_id: existing,
                removed_source: true,
            })
        );
        assert!(core.project(temp2).is_none());
        assert!(
            core.project_agent_sessions(existing)
                .iter()
                .any(|session| session.agent_session_id == "sess-2")
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn binding_into_worktree_keeps_its_repository_when_source_is_the_main_checkout() {
        let dir = test_dir("bind-main-repo");
        let main = dir.join("kumu");
        let gitdir = main.join(".git/worktrees/feat");
        let worktree = dir.join("kumu-feat");
        std::fs::create_dir_all(&gitdir).unwrap();
        std::fs::create_dir_all(&worktree).unwrap();
        std::fs::write(
            worktree.join(".git"),
            format!("gitdir: {}\n", gitdir.display()),
        )
        .unwrap();
        let mut core = WorkspaceCore::in_memory();
        let mut events = Vec::new();
        let repo = core
            .add_project(main.to_str().unwrap(), &mut events)
            .unwrap();
        let Some(ProjectDirSync::Migrate {
            target_id,
            removed_source,
        }) = core.bind_project_directory(repo, worktree.to_str().unwrap(), &mut events)
        else {
            panic!("binding into a linked worktree should add a child project");
        };
        assert!(!removed_source);
        assert_eq!(
            core.project(repo).unwrap().path,
            main.canonicalize().unwrap().to_string_lossy()
        );
        assert_eq!(core.project(target_id).unwrap().parent_id, Some(repo));
        assert_eq!(core.project(target_id).unwrap().name, "kumu-feat");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn hidden_bare_worktrees_group_under_their_project_directory() {
        let dir = test_dir("bare-worktree");
        let project = dir.join("project");
        let gitdir = project.join(".bare/worktrees/topic");
        let worktree = project.join("topic");
        std::fs::create_dir_all(&gitdir).unwrap();
        std::fs::create_dir_all(&worktree).unwrap();
        std::fs::write(
            worktree.join(".git"),
            format!("gitdir: {}\n", gitdir.display()),
        )
        .unwrap();
        let mut core = WorkspaceCore::in_memory();
        let mut events = Vec::new();
        let id = core
            .add_project(worktree.to_str().unwrap(), &mut events)
            .unwrap();
        let repo = core.project_by_path(&project).expect("repository row");
        assert_eq!(core.project(repo).unwrap().name, "project");
        assert_eq!(core.project(id).unwrap().parent_id, Some(repo));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn notification_navigation_restores_the_exact_terminal_and_acknowledges_only_its_pane() {
        use crate::term::{Term, TermColors};
        use std::collections::HashMap;

        let mut terms = HashMap::new();
        for (id, project, pane, parked_for) in [
            (1, 10, Some(1), None),
            (2, 10, Some(2), None),
            (3, 20, None, Some(3)),
        ] {
            let (term, _wake) = Term::launch(
                "/bin/cat".into(),
                Vec::new(),
                std::env::temp_dir(),
                TermColors::default(),
            );
            terms.insert(
                id,
                LiveTerm {
                    term,
                    project,
                    launch_cwd: std::env::temp_dir().to_string_lossy().into_owned(),
                    pane,
                    parked_for,
                    launch: PaneLaunch::Shell,
                    started: Instant::now(),
                    last_notification: None,
                    last_title: String::new(),
                },
            );
        }
        let mut core = WorkspaceCore::in_memory();
        core.terms = terms;
        core.pane_term = HashMap::from([(1, 1), (2, 2)]);
        core.term_lru = vec![3, 1, 2];
        core.next_term = 4;

        assert!(!core.notification_is_read(1, None), "inactive window");
        assert!(
            !core.notification_is_read(2, Some(1)),
            "same project, other pane"
        );
        assert!(core.notification_is_read(1, Some(1)));
        assert!(!core.notification_is_read(3, Some(1)), "parked terminal");
        assert_eq!(core.reveal_terminal(2), Some((2, 10)));
        assert_eq!(
            core.pane_term[&1], 1,
            "an already visible terminal keeps its pane"
        );
        assert_eq!(core.reveal_terminal(3), Some((3, 20)));
        assert_eq!(core.pane_term[&1], 1);
        assert_eq!(core.pane_term[&2], 2);
        assert_eq!(core.pane_term[&3], 3);
        assert_eq!(core.terms[&3].pane, Some(3));
        assert_eq!(core.terms[&3].parked_for, None);
        assert!(core.notification_is_read(3, Some(3)));
        core.hide_terminal(3);
        assert_eq!(core.parked_terminal(20, 3), Some(3));
        core.drop_terminal(1);
        assert!(
            core.notification_is_read(1, None),
            "removed terminal clears stale attention"
        );
        assert_eq!(
            core.reveal_terminal(1),
            None,
            "stale notification cannot restart a process"
        );
    }

    /// A shell pane's adopted launch survives only while the agent is still a
    /// child of that shell.
    #[test]
    fn the_process_tree_finds_an_agent_below_its_shell() {
        let ps = "\
    1     0 /sbin/launchd
  100     1 /bin/zsh -l
  101   100 /Users/me/.opencode/bin/opencode --session abc
  102   101 /usr/bin/git status
  200     1 /Applications/Other.app/Contents/MacOS/opencode-helper
";
        assert!(super::tree_runs(ps, 100, "opencode"));
        assert!(super::tree_runs(ps, 1, "opencode"));
        assert!(!super::tree_runs(ps, 100, "claude"));
        assert!(
            !super::tree_runs(ps, 100, "zsh"),
            "the shell itself is not a descendant"
        );
    }

    #[test]
    fn terminal_evictions_stop_lru_parked_terminals_but_never_visible_ones() {
        assert!(terminal_evictions(&[1, 2, 3], 3, 4).is_empty());
        assert_eq!(terminal_evictions(&[1, 2, 3, 4], 4, 4), vec![1]);
        assert_eq!(terminal_evictions(&[1, 2, 3, 4, 5], 5, 4), vec![1, 2]);
        assert!(terminal_evictions(&[], 12, 12).is_empty());
        assert!(terminal_evictions(&[], 40, 12).is_empty());
        assert_eq!(terminal_evictions(&[7], 40, 12), vec![7]);
    }

    /// A Finder-launched `.app` starts in `/`; the first project must not open
    /// its shell at the filesystem root when a home directory exists.
    #[test]
    fn a_first_run_never_opens_at_the_filesystem_root() {
        let home = PathBuf::from("/Users/kumu");
        assert_eq!(
            first_run_dir_from(Some(PathBuf::from("/")), Some(home.clone())),
            home
        );
        assert_eq!(first_run_dir_from(None, Some(home.clone())), home);
        assert_eq!(
            first_run_dir_from(Some(PathBuf::from("/repo/kumu")), Some(home)),
            PathBuf::from("/repo/kumu"),
            "a real working directory still wins"
        );
        assert_eq!(
            first_run_dir_from(Some(PathBuf::from("/")), None),
            PathBuf::from("/")
        );
    }

    #[test]
    fn deleting_a_project_removes_its_linked_worktrees() {
        let mut core = WorkspaceCore::in_memory();
        let mut events = Vec::new();
        let parent = core
            .add_project("/tmp/kumu-delete-root", &mut events)
            .expect("parent project");
        let worktree = core
            .add_worktree(parent, "feature", "/tmp/kumu-delete-feature", &mut events)
            .expect("linked worktree");
        assert_eq!(core.project_tree_ids(parent), vec![parent, worktree]);

        core.delete_project(parent, &mut events)
            .expect("delete project tree");
        assert!(core.projects().is_empty());
    }

    /// A worktree opened through a path that differs only in its written form
    /// still resolves to the row that owns it.
    #[test]
    fn a_worktree_path_matches_the_project_that_owns_it() {
        let dir = std::env::temp_dir().join(format!(
            "kumu-open-worktree-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let worktree = dir.join("repo-feat");
        std::fs::create_dir_all(&worktree).unwrap();
        let projects = vec![project(1, "/repo"), project(2, &worktree.to_string_lossy())];
        assert_eq!(
            super::project_for_path(&projects, &worktree.join(".")),
            Some(2),
            "a path written differently still names the same directory"
        );
        assert_eq!(super::project_for_path(&projects, &dir.join("other")), None);

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn spinner_and_blink_frames_do_not_reemit_pane_titles() {
        assert_eq!(
            super::changed_pane_title("", "⠋ Claude Code").as_deref(),
            Some("Claude Code")
        );
        assert_eq!(
            super::changed_pane_title("Claude Code", "⠹ Claude Code"),
            None
        );
        assert_eq!(
            super::changed_pane_title("Claude Code", "✳ Fix sidebar").as_deref(),
            Some("Fix sidebar")
        );
        assert_eq!(
            super::changed_pane_title(
                "[herdr] config | app",
                "[ ! ] Action Required | [herdr] config | app",
            ),
            None
        );
        assert_eq!(
            super::changed_pane_title("[herdr] config | app", "⠋ [herdr] config | app"),
            None
        );
    }

    #[test]
    fn process_tree_detects_agent_below_shell_and_ignores_unrelated_commands() {
        let ps = "\
  100   1 /bin/zsh -l
  101 100 node /Users/me/.npm-global/bin/pi
  200   1 /bin/zsh -l
  201 200 vim pi
  300   1 /bin/zsh -l
  301 300 /opt/homebrew/bin/codex
";
        let tree = super::ProcessTree::parse(ps);
        let matchers = vec![
            ("pi", vec!["pi".to_string()]),
            ("codex", vec!["codex".to_string()]),
        ];
        assert_eq!(tree.detect_agent(100, &matchers).as_deref(), Some("pi"));
        assert_eq!(tree.detect_agent(200, &matchers), None);
        assert_eq!(tree.detect_agent(300, &matchers).as_deref(), Some("codex"));
    }

    #[test]
    fn agent_terminal_refuses_shell_panes_and_missing_panes() {
        use crate::term::{Term, TermColors};

        let mut core = WorkspaceCore::in_memory();
        for (id, launch) in [(1, PaneLaunch::Shell), (2, PaneLaunch::new_agent("claude"))] {
            let (term, _wake) = Term::launch(
                "/bin/cat".into(),
                Vec::new(),
                std::env::temp_dir(),
                TermColors::default(),
            );
            core.terms.insert(
                id,
                LiveTerm {
                    term,
                    project: 1,
                    launch_cwd: std::env::temp_dir().to_string_lossy().into_owned(),
                    pane: Some(id),
                    parked_for: None,
                    launch,
                    started: Instant::now(),
                    last_notification: None,
                    last_title: String::new(),
                },
            );
            core.pane_term.insert(id, id);
        }
        let error = core
            .agent_terminal(1)
            .err()
            .expect("a shell pane must be refused");
        assert_eq!(error.kind, "notAgent");
        assert!(core.agent_terminal(2).is_ok(), "an agent pane is allowed");
        let error = core
            .agent_terminal(99)
            .err()
            .expect("a missing pane must be refused");
        assert_eq!(error.kind, "paneGone");
    }
}

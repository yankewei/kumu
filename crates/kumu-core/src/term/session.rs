//! The thread that owns one PTY and its terminal emulator.

use std::collections::VecDeque;
use std::io::{Read, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Sender, SyncSender};
use std::sync::{Arc, Condvar, Mutex, Weak};
use std::time::{Duration, Instant};

use futures::channel::mpsc::UnboundedReceiver;
use portable_pty::PtySize;

use super::Hyperlink;
use super::pty::{self, Pty};
use super::vt::{
    KeyInput, MAX_NOTIFICATIONS, MAX_PROGRAM_STATUSES, MouseInput, MouseMods, SelectStep, Snapshot,
    TermColors, TermNotification, TermProgramStatus, Vt,
};

/// How long a content read waits for the terminal thread.
const CONTENT_TIMEOUT: Duration = Duration::from_secs(5);

/// A hover probe answers a click or a highlight; a terminal buried in output
/// may answer late, but the pointer has moved on by then.
const LINK_TIMEOUT: Duration = Duration::from_millis(500);

/// Maximum wait for selection text on mouse release.
const SELECT_TIMEOUT: Duration = Duration::from_millis(200);

/// Backpressure limit for unread PTY output chunks before `kumu-pty` pauses.
const MAX_PTY_BUFFER_BYTES: usize = 512 * 1024;

/// Maximum PTY bytes drained in one batch before publishing a frame.
const MAX_BATCH_BYTES: usize = 256 * 1024;

/// Maximum time spent coalescing queued PTY chunks in one batch.
const MAX_BATCH_TIME: Duration = Duration::from_millis(4);

/// Bounded capacity of the asynchronous PTY writer queue.
const PTY_WRITE_QUEUE: usize = 64;

fn terminate_process_group(child: &mut Box<dyn portable_pty::Child + Send + Sync>) {
    if let Some(pid) = child.process_id()
        && let Ok(pgid) = libc::pid_t::try_from(pid)
        && pgid > 0
    {
        unsafe {
            libc::kill(-pgid, libc::SIGHUP);
        }
        // Give the process group a brief window to react to SIGHUP before
        // SIGKILL. The shell may exit quickly while background children (dev
        // servers, jobs) still hold the group, so the group is always killed
        // even when the shell itself is already gone.
        let deadline = Instant::now() + Duration::from_millis(40);
        while Instant::now() < deadline {
            if matches!(child.try_wait(), Ok(Some(_))) {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        unsafe {
            libc::kill(-pgid, libc::SIGKILL);
        }
    }
    let _ = child.kill();
    let _ = child.wait();
}

/// Maximum arrow-key repeats sent in one control scroll on an alt-screen TUI
/// without mouse tracking, so a single request cannot flood the PTY.
const MAX_ALT_SCREEN_SCROLL_KEYS: usize = 50;

/// Result of a control-socket scroll request executed on the session thread.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScrollOutcome {
    /// Actual viewport offset delta on primary screen (`0` = already at edge),
    /// or `None` when forwarded to a TUI (`mouse_tracking` / `alt_screen`).
    pub moved: Option<i32>,
    /// True when bytes were written to the PTY and callers should wait briefly
    /// for the TUI to redraw.
    pub wait_redraw: bool,
}

/// Bounded capacity of each remote PTY byte-stream subscriber queue.
/// A slow remote client is dropped rather than applying backpressure to the
/// local desktop terminal.
const PTY_SUBSCRIBER_QUEUE: usize = 256;

/// Wait briefly for an agent TUI to start redrawing after an attach-time
/// `SIGWINCH`. Quiet shells that emit nothing on resize return after this
/// shorter window instead of consuming the full redraw budget.
const ATTACH_RESIZE_FIRST_OUTPUT_WAIT: Duration = Duration::from_millis(160);
/// Quiet period after the latest redraw frame before capturing the initial
/// remote snapshot.
const ATTACH_RESIZE_QUIET_WAIT: Duration = Duration::from_millis(55);
/// Hard upper bound for waiting on an attach-time resize redraw.
const ATTACH_RESIZE_MAX_WAIT: Duration = Duration::from_millis(280);
/// Polling step while watching `frame_rev` settle.
const ATTACH_RESIZE_POLL: Duration = Duration::from_millis(10);
/// End-to-end budget for `subscribe_pty` (kept strictly under the remote
/// bridge's 5s `COMMAND_TIMEOUT` so two-phase attach never exceeds caller timeout).
const ATTACH_TOTAL_TIMEOUT: Duration = Duration::from_millis(4_500);
/// Upper bound for the first resize-prepare round trip inside `subscribe_pty`.
const ATTACH_PREPARE_TIMEOUT: Duration = Duration::from_secs(2);

/// RAII guard keeping [`Term::has_remote_subscribers`] active while an
/// attach-time resize runs and waits for the TUI to finish redrawing before the
/// live subscriber lease takes over.
struct PendingRemoteGuard(Arc<Live>);

impl Drop for PendingRemoteGuard {
    fn drop(&mut self) {
        self.0.release_pending_remote_lease();
    }
}

enum AttachPrepare {
    /// No resize was needed (or the process already exited); subscription is ready immediately.
    Ready(PtySubscription),
    /// The PTY was resized to the remote viewport; wait for redraw to settle, then snapshot.
    Resized { after_rev: u64 },
}

/// RAII guard that unregisters one remote PTY subscriber when dropped, so
/// [`Term::has_remote_subscribers`] clears immediately on detach even if the
/// PTY produces no further output, and the last lease restores the desktop
/// viewport automatically.
pub struct PtyLease {
    inner: Option<(Arc<Live>, u64)>,
}

impl PtyLease {
    /// No-op lease for tests and fallback closed subscriptions.
    pub fn detached() -> Self {
        Self { inner: None }
    }

    /// Re-assert this remote client's viewport if the desktop reclaimed it
    /// while the client remained attached and its stream is still active.
    pub fn reclaim_remote_viewport(&self, cols: u16, rows: u16) {
        if cols == 0 || rows == 0 {
            return;
        }
        let Some((live, id)) = &self.inner else {
            return;
        };
        if live.reclaim_remote_viewport_for(*id)
            && let Some(inbox) = live.inbox.upgrade()
        {
            inbox.send_control(Msg::ResizeRemote { cols, rows });
        }
    }
}

impl Drop for PtyLease {
    fn drop(&mut self) {
        if let Some((live, id)) = self.inner.take() {
            live.remove_pty_subscriber(id);
        }
    }
}

/// Live attachment to a pane's raw PTY byte stream, seeded with an ANSI
/// redraw snapshot of the current screen.
pub struct PtySubscription {
    pub cols: u16,
    pub rows: u16,
    pub initial_ansi: Vec<u8>,
    pub rx: mpsc::Receiver<Vec<u8>>,
    pub lease: PtyLease,
}

struct Live {
    screen: Mutex<Snapshot>,
    notifications: Mutex<VecDeque<TermNotification>>,
    program_statuses: Mutex<VecDeque<TermProgramStatus>>,
    clipboard: Mutex<Option<String>>,
    pty_subscribers: Mutex<Vec<(u64, SyncSender<Vec<u8>>)>>,
    pending_remote_leases: AtomicUsize,
    /// True while remote clients hold viewport ownership; cleared when the
    /// last lease drops or when the user interacts with the desktop pane.
    remote_viewport_active: AtomicBool,
    /// Authoritative desktop viewport `(cols, rows, cell_w, cell_h)` restored
    /// when the last remote lease drops. Never overwritten by remote resizes.
    desktop_size: Mutex<Option<(u16, u16, u32, u32)>>,
    inbox: Weak<Inbox>,
    next_subscriber_id: AtomicU64,
    queued: AtomicBool,
    /// Monotonic counter bumped on every published snapshot, used by control
    /// requests to observe TUI redraws even on hidden/parked panes.
    frame_rev: AtomicU64,
    /// The PTY child (the shell), or 0 before it is spawned.
    pid: AtomicU64,
    /// Per-pane random token authenticating `kumu-session:` OSC reports.
    session_token: String,
    wake: futures::channel::mpsc::UnboundedSender<()>,
}

impl Live {
    fn publish(&self, snapshot: Snapshot, force_wake: bool) {
        *self.screen.lock().unwrap_or_else(|e| e.into_inner()) = snapshot;
        self.frame_rev.fetch_add(1, Ordering::Release);
        let was_queued = self.queued.swap(true, Ordering::SeqCst);
        if !was_queued || force_wake {
            let _ = self.wake.unbounded_send(());
        }
    }

    fn wake_for_effect(&self) {
        self.queued.store(true, Ordering::SeqCst);
        let _ = self.wake.unbounded_send(());
    }

    fn set_desktop_size(&self, cols: u16, rows: u16, cell_w: u32, cell_h: u32) {
        if cols == 0 || rows == 0 {
            return;
        }
        *self.desktop_size.lock().unwrap_or_else(|e| e.into_inner()) =
            Some((cols, rows, cell_w, cell_h));
    }

    fn init_desktop_size_if_unset(&self, cols: u16, rows: u16, cell_w: u32, cell_h: u32) {
        if cols == 0 || rows == 0 {
            return;
        }
        let mut slot = self.desktop_size.lock().unwrap_or_else(|e| e.into_inner());
        if slot.is_none() {
            *slot = Some((cols, rows, cell_w, cell_h));
        }
    }

    fn desktop_size(&self) -> Option<(u16, u16, u32, u32)> {
        *self.desktop_size.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn request_restore_desktop(&self) {
        if let Some(inbox) = self.inbox.upgrade() {
            inbox.send_control(Msg::RestoreDesktop);
        }
    }

    fn broadcast_pty(&self, bytes: &[u8]) {
        if bytes.is_empty() {
            return;
        }
        let mut subs = self
            .pty_subscribers
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if subs.is_empty() {
            return;
        }
        subs.retain(|(_, tx)| tx.try_send(bytes.to_vec()).is_ok());
    }

    fn add_pty_subscriber(self: &Arc<Self>, tx: SyncSender<Vec<u8>>) -> PtyLease {
        let id = self.next_subscriber_id.fetch_add(1, Ordering::Relaxed);
        {
            let mut subs = self
                .pty_subscribers
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            subs.push((id, tx));
            self.remote_viewport_active.store(true, Ordering::Release);
        }
        PtyLease {
            inner: Some((Arc::clone(self), id)),
        }
    }

    fn remove_pty_subscriber(&self, id: u64) {
        let now_empty = {
            let mut subs = self
                .pty_subscribers
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            subs.retain(|(sub_id, _)| *sub_id != id);
            let empty = subs.is_empty() && self.pending_remote_leases.load(Ordering::Acquire) == 0;
            if empty {
                self.remote_viewport_active.store(false, Ordering::Release);
            }
            empty
        };
        if now_empty {
            self.request_restore_desktop();
        }
    }

    fn acquire_pending_remote_lease(self: &Arc<Self>) -> PendingRemoteGuard {
        {
            let _subs = self
                .pty_subscribers
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            self.pending_remote_leases.fetch_add(1, Ordering::AcqRel);
            self.remote_viewport_active.store(true, Ordering::Release);
        }
        PendingRemoteGuard(Arc::clone(self))
    }

    fn release_pending_remote_lease(&self) {
        let now_empty = {
            let subs = self
                .pty_subscribers
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let prev = self.pending_remote_leases.fetch_sub(1, Ordering::AcqRel);
            let empty = prev == 1 && subs.is_empty();
            if empty {
                self.remote_viewport_active.store(false, Ordering::Release);
            }
            empty
        };
        if now_empty {
            self.request_restore_desktop();
        }
    }

    /// Re-activate remote viewport ownership for a still-live subscriber `id`.
    /// Returns `true` only when ownership transitioned from desktop to remote.
    fn reclaim_remote_viewport_for(&self, id: u64) -> bool {
        let subs = self
            .pty_subscribers
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if !subs.iter().any(|(sub_id, _)| *sub_id == id) {
            return false;
        }
        !self.remote_viewport_active.swap(true, Ordering::AcqRel)
    }

    /// Activate remote viewport ownership for an explicit remote resize only if
    /// at least one remote lease is currently held.
    fn activate_remote_viewport_if_subscribed(&self) -> bool {
        let subs = self
            .pty_subscribers
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if subs.is_empty() && self.pending_remote_leases.load(Ordering::Acquire) == 0 {
            return false;
        }
        self.remote_viewport_active.store(true, Ordering::Release);
        true
    }

    fn has_pty_subscribers(&self) -> bool {
        self.pending_remote_leases.load(Ordering::Acquire) > 0
            || !self
                .pty_subscribers
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .is_empty()
    }

    fn has_remote_viewport(&self) -> bool {
        self.remote_viewport_active.load(Ordering::Acquire) && self.has_pty_subscribers()
    }
}

struct InboxState {
    control: VecDeque<Msg>,
    pty_bytes: VecDeque<Vec<u8>>,
    pty_queued_bytes: usize,
    eof: bool,
    shutdown: bool,
    closed: bool,
}

/// Priority mailbox for `kumu-term`: control/UI commands always preempt PTY
/// output floods, while PTY reads apply bounded backpressure so a flooding
/// child cannot OOM Kumu.
struct Inbox {
    state: Mutex<InboxState>,
    item_cv: Condvar,
    space_cv: Condvar,
}

enum NextWork {
    Shutdown,
    Control(Msg),
    PtyBatch(Vec<Vec<u8>>),
    Eof,
    Timeout,
}

impl Inbox {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(InboxState {
                control: VecDeque::new(),
                pty_bytes: VecDeque::new(),
                pty_queued_bytes: 0,
                eof: false,
                shutdown: false,
                closed: false,
            }),
            item_cv: Condvar::new(),
            space_cv: Condvar::new(),
        })
    }

    fn send_control(&self, msg: Msg) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.closed {
            return;
        }
        // Coalesce queued resizes so animated panel transitions and fast window
        // drags never back up stale intermediate column widths in the VT thread.
        if let Msg::Resize { .. } = msg
            && let Some(existing) = state
                .control
                .iter_mut()
                .rev()
                .find(|queued| matches!(queued, Msg::Resize { .. }))
        {
            *existing = msg;
        } else if let Msg::ResizeRemote { .. } = msg
            && let Some(back @ Msg::ResizeRemote { .. }) = state.control.back_mut()
        {
            *back = msg;
        } else {
            state.control.push_back(msg);
        }
        self.item_cv.notify_one();
    }

    fn send_shutdown(&self) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.shutdown = true;
        state.closed = true;
        self.item_cv.notify_one();
        self.space_cv.notify_all();
    }

    fn close(&self) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.closed = true;
        self.space_cv.notify_all();
    }

    fn push_pty(&self, chunk: Vec<u8>) -> bool {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        while state.pty_queued_bytes >= MAX_PTY_BUFFER_BYTES && !state.closed {
            state = self.space_cv.wait(state).unwrap_or_else(|e| e.into_inner());
        }
        if state.closed {
            return false;
        }
        state.pty_queued_bytes += chunk.len();
        state.pty_bytes.push_back(chunk);
        self.item_cv.notify_one();
        true
    }

    /// Return unprocessed chunks from a time-sliced batch to the front of the
    /// queue in original byte order so bursts never drop bytes mid-sequence.
    fn requeue_pty_front(&self, chunks: Vec<Vec<u8>>) {
        if chunks.is_empty() {
            return;
        }
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        for chunk in chunks.into_iter().rev() {
            state.pty_queued_bytes += chunk.len();
            state.pty_bytes.push_front(chunk);
        }
        self.item_cv.notify_one();
    }

    fn push_eof(&self) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.eof = true;
        self.item_cv.notify_one();
    }

    fn next(&self, timeout: Option<Duration>) -> NextWork {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let deadline = timeout.map(|d| Instant::now() + d);
        loop {
            if state.shutdown {
                return NextWork::Shutdown;
            }
            if let Some(msg) = state.control.pop_front() {
                return NextWork::Control(msg);
            }
            if !state.pty_bytes.is_empty() {
                let mut batch = Vec::new();
                let mut total = 0usize;
                while let Some(chunk) = state.pty_bytes.pop_front() {
                    let len = chunk.len();
                    state.pty_queued_bytes = state.pty_queued_bytes.saturating_sub(len);
                    total += len;
                    batch.push(chunk);
                    if total >= MAX_BATCH_BYTES {
                        break;
                    }
                }
                self.space_cv.notify_all();
                return NextWork::PtyBatch(batch);
            }
            if state.eof {
                state.eof = false;
                return NextWork::Eof;
            }
            match deadline {
                Some(until) => {
                    let remaining = until.saturating_duration_since(Instant::now());
                    if remaining.is_zero() {
                        return NextWork::Timeout;
                    }
                    let (guard, res) = self
                        .item_cv
                        .wait_timeout(state, remaining)
                        .unwrap_or_else(|e| e.into_inner());
                    state = guard;
                    if res.timed_out()
                        && !state.shutdown
                        && state.control.is_empty()
                        && state.pty_bytes.is_empty()
                        && !state.eof
                    {
                        return NextWork::Timeout;
                    }
                }
                None => {
                    state = self.item_cv.wait(state).unwrap_or_else(|e| e.into_inner());
                }
            }
        }
    }
}

enum Msg {
    /// Bytes to write to the PTY (IME commit).
    Write(Vec<u8>),
    /// Clipboard text, encoded for the program's paste mode.
    Paste(Vec<u8>),
    Key(KeyInput),
    /// Mouse report for a program that tracks the mouse.
    Mouse(MouseInput),
    /// Selection gesture; optional reply carries the selected text after Release.
    Select {
        step: SelectStep,
        col: u16,
        row: u16,
        x: f32,
        y: f32,
        cell_w: f32,
        height: f32,
        reply: Option<Sender<Option<String>>>,
    },
    ClearSelection,
    ResetSelectionGesture,
    /// Scroll the primary viewport while dragging a selection, then re-apply
    /// the drag endpoint in a single frame.
    SelectScroll {
        lines: isize,
        col: u16,
        row: u16,
        x: f32,
        y: f32,
        cell_w: f32,
        height: f32,
    },
    SelectionText(Sender<Option<String>>),
    /// The OSC 8 hyperlink on a viewport cell, with the cells it covers.
    HyperlinkAt {
        col: u16,
        row: u16,
        reply: Sender<Option<Hyperlink>>,
    },
    /// Find bar: set the needle (empty clears), or walk matches.
    SearchSet(String),
    SearchStep {
        older: bool,
    },
    SearchClear,
    /// The screen and up to `history` rows above it, as plain text.
    Content {
        history: usize,
        reply: Sender<Option<String>>,
    },
    PrepareRemoteAttachResize {
        cols: u16,
        rows: u16,
        reply: Sender<AttachPrepare>,
    },
    SubscribePty {
        reply: Sender<PtySubscription>,
    },
    /// Scroll the viewport (primary screen) or send arrows / mouse wheel.
    Scroll {
        lines: isize,
        /// Local pixel position inside the grid, for mouse-wheel reports.
        x: f32,
        y: f32,
        cell_w: f32,
        cell_h: f32,
        mods: MouseMods,
    },
    /// Scroll initiated by the local control socket (`kumu pane scroll`),
    /// computing pixel coordinates from the VT's own cell size.
    ScrollControl {
        lines: isize,
        col: Option<u16>,
        row: Option<u16>,
        reply: Sender<ScrollOutcome>,
    },
    Resize {
        cols: u16,
        rows: u16,
        cell_w: u32,
        cell_h: u32,
    },
    /// Resize initiated by a remote mobile client; does not overwrite the
    /// remembered desktop viewport.
    ResizeRemote {
        cols: u16,
        rows: u16,
    },
    /// Synchronous variant of [`Msg::ResizeRemote`] that reports the post-resize
    /// `frame_rev` (or `None` when no resize occurred) so the caller can wait
    /// briefly for the TUI's `SIGWINCH` redraw to settle.
    ResizeRemoteSync {
        cols: u16,
        rows: u16,
        reply: Sender<Option<u64>>,
    },
    /// Restore the remembered desktop viewport after the last remote lease drops.
    RestoreDesktop,
    Colors(TermColors),
    /// Clear retained OSC 7501 records after an agent exits or switches inside
    /// a shell pane so stale child records cannot leak into the next program.
    ResetProgramStatus,
}

/// Sends shutdown when the last [`Term`] handle is dropped.
struct Close {
    inbox: Arc<Inbox>,
}

impl Drop for Close {
    fn drop(&mut self) {
        self.inbox.send_shutdown();
    }
}

/// Handle to a running terminal. Dropping the last handle stops the process.
#[derive(Clone)]
pub struct Term {
    inbox: Arc<Inbox>,
    live: Arc<Live>,
    /// Keeps the process alive until the last handle is dropped.
    _close: Arc<Close>,
}

impl Term {
    /// Start `program` in `cwd` on a new PTY. The receiver wakes when the grid changes.
    pub fn launch(
        program: String,
        args: Vec<String>,
        cwd: PathBuf,
        colors: TermColors,
    ) -> (Self, UnboundedReceiver<()>) {
        Self::launch_in_pane(None, program, args, cwd, colors)
    }

    /// Start a program that belongs to a Kumu pane: the pane id travels in
    /// `KUMU_PANE`, so a program can tell which pane it runs in and ask the
    /// app about its neighbours.
    pub fn launch_in_pane(
        pane: Option<u64>,
        program: String,
        args: Vec<String>,
        cwd: PathBuf,
        colors: TermColors,
    ) -> (Self, UnboundedReceiver<()>) {
        let inbox = Inbox::new();
        let (wake, wake_rx) = futures::channel::mpsc::unbounded();
        let command = std::path::Path::new(&program)
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or(program.clone());
        let cwd_text = cwd.display().to_string();
        let session_token = pty::generate_session_token();
        let live = Arc::new(Live {
            screen: Mutex::new(Snapshot::blank_with(
                &command, &cwd_text, colors.fg, colors.bg,
            )),
            notifications: Mutex::new(VecDeque::new()),
            program_statuses: Mutex::new(VecDeque::new()),
            clipboard: Mutex::new(None),
            pty_subscribers: Mutex::new(Vec::new()),
            pending_remote_leases: AtomicUsize::new(0),
            remote_viewport_active: AtomicBool::new(false),
            desktop_size: Mutex::new(None),
            inbox: Arc::downgrade(&inbox),
            next_subscriber_id: AtomicU64::new(1),
            queued: AtomicBool::new(false),
            frame_rev: AtomicU64::new(0),
            pid: AtomicU64::new(0),
            session_token: session_token.clone(),
            wake,
        });
        let thread_inbox = Arc::clone(&inbox);
        let thread_live = Arc::clone(&live);
        let launch = Launch {
            pane,
            program,
            args,
            cwd,
            command: command.clone(),
            cwd_text: cwd_text.clone(),
            colors,
            session_token,
        };
        if let Err(error) = std::thread::Builder::new()
            .name("kumu-term".into())
            .spawn(move || run(launch, thread_inbox, thread_live))
        {
            // Thread creation can fail under memory/thread pressure. Keep the
            // same error channel every other spawn failure uses instead of
            // taking the whole app down.
            let mut snapshot = Snapshot::blank_with(&command, &cwd_text, colors.fg, colors.bg);
            snapshot.exited = true;
            snapshot.spawn_error = Some(format!("无法创建终端线程：{error}"));
            live.publish(snapshot, true);
            inbox.close();
        }
        let _close = Arc::new(Close {
            inbox: Arc::clone(&inbox),
        });
        (
            Self {
                inbox,
                live,
                _close,
            },
            wake_rx,
        )
    }

    pub fn snapshot(&self) -> Snapshot {
        self.live
            .screen
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Subscribe to raw PTY output bytes for remote terminal rendering.
    /// Executed atomically on the terminal thread (snapshot then register) so
    /// no PTY chunk is ever duplicated in both `initial_ansi` and `rx` or lost
    /// between them.
    ///
    /// When `size` changes the viewport of a live pane, the PTY is resized
    /// under an immediate remote lease and we wait briefly for the running TUI
    /// to finish its `SIGWINCH` redraw before capturing `initial_ansi`. That
    /// prevents the mobile client from flashing a stale reflowed frame and
    /// immediately redrawing.
    pub fn subscribe_pty(&self, size: Option<(u16, u16)>) -> PtySubscription {
        let deadline = Instant::now() + ATTACH_TOTAL_TIMEOUT;
        // Acquire the pending remote lease before enqueueing `Prepare` so
        // desktop layout resizes yield immediately instead of racing into the
        // control queue behind the attach resize.
        let _pending_hold = size.map(|_| self.live.acquire_pending_remote_lease());

        if let Some((cols, rows)) = size {
            let (prep_tx, prep_rx) = mpsc::channel();
            self.inbox.send_control(Msg::PrepareRemoteAttachResize {
                cols,
                rows,
                reply: prep_tx,
            });
            let prep_timeout = deadline
                .saturating_duration_since(Instant::now())
                .min(ATTACH_PREPARE_TIMEOUT);
            match prep_rx.recv_timeout(prep_timeout) {
                Ok(AttachPrepare::Ready(sub)) => return sub,
                Ok(AttachPrepare::Resized { after_rev }) => {
                    self.wait_for_resize_redraw(after_rev, deadline);
                }
                Err(_) => return self.fallback_closed_subscription(),
            }
        }

        let (reply_tx, reply_rx) = mpsc::channel();
        self.inbox
            .send_control(Msg::SubscribePty { reply: reply_tx });
        let remaining = deadline.saturating_duration_since(Instant::now());
        if let Ok(sub) = reply_rx.recv_timeout(remaining) {
            return sub;
        }
        self.fallback_closed_subscription()
    }

    fn wait_for_resize_redraw(&self, after_rev: u64, deadline: Instant) {
        let started = Instant::now();
        let max_deadline = deadline.min(started + ATTACH_RESIZE_MAX_WAIT);
        let mut last_rev = after_rev;
        let mut changed_at: Option<Instant> = None;
        loop {
            let now = Instant::now();
            if now >= max_deadline {
                break;
            }
            let rev = self.frame_rev();
            if rev != last_rev {
                last_rev = rev;
                changed_at = Some(now);
            } else if let Some(at) = changed_at {
                if now.saturating_duration_since(at) >= ATTACH_RESIZE_QUIET_WAIT {
                    break;
                }
            } else if now.saturating_duration_since(started) >= ATTACH_RESIZE_FIRST_OUTPUT_WAIT {
                break;
            }
            let sleep = ATTACH_RESIZE_POLL.min(max_deadline.saturating_duration_since(now));
            if sleep.is_zero() {
                break;
            }
            std::thread::sleep(sleep);
        }
    }

    fn fallback_closed_subscription(&self) -> PtySubscription {
        // Fallback when the terminal thread has already exited: return the
        // last published screen with a closed stream.
        let snapshot = self.snapshot();
        let cols = snapshot
            .cells
            .first()
            .map(|row| row.len() as u16)
            .unwrap_or(80);
        let rows = snapshot.rows;
        let initial_ansi = snapshot.to_ansi();
        let (_, rx) = mpsc::sync_channel(1);
        PtySubscription {
            cols,
            rows,
            initial_ansi,
            rx,
            lease: PtyLease::detached(),
        }
    }

    /// True while at least one remote client is actively attached to this
    /// terminal's PTY stream.
    pub fn has_remote_subscribers(&self) -> bool {
        self.live.has_pty_subscribers()
    }

    /// True while a remote client currently owns this terminal's viewport.
    /// Desktop layout resizes yield until all remote leases drop or the user
    /// interacts directly with the desktop pane.
    pub fn has_remote_viewport(&self) -> bool {
        self.live.has_remote_viewport()
    }

    /// Remember the latest desktop canvas dimensions without applying them yet
    /// (used while a remote client owns the viewport so detach restores the
    /// up-to-date desktop geometry).
    pub fn set_desktop_size(&self, cols: u16, rows: u16, cell_w: u32, cell_h: u32) {
        self.live.set_desktop_size(cols, rows, cell_w, cell_h);
    }

    /// Resize from the desktop UI and record these dimensions as the
    /// authoritative desktop viewport to restore after remote sessions end.
    pub fn resize_desktop(&self, cols: u16, rows: u16, cell_w: u32, cell_h: u32) {
        self.live.set_desktop_size(cols, rows, cell_w, cell_h);
        self.resize(cols, rows, cell_w, cell_h);
    }

    /// Resize from a remote client; activates remote viewport ownership
    /// without overwriting the remembered desktop dimensions. Ignored when no
    /// remote lease is currently held.
    pub fn resize_remote(&self, cols: u16, rows: u16) {
        if cols == 0 || rows == 0 {
            return;
        }
        if !self.live.activate_remote_viewport_if_subscribed() {
            return;
        }
        self.inbox.send_control(Msg::ResizeRemote { cols, rows });
    }

    /// Resize from a remote client and wait briefly for the running TUI to
    /// finish its `SIGWINCH` redraw before returning. Keeps subsequent input
    /// (such as slash-command modals) from racing ahead of a `CSI 3 J` reflow.
    pub fn resize_remote_and_wait(&self, cols: u16, rows: u16) {
        if cols == 0 || rows == 0 {
            return;
        }
        if !self.live.activate_remote_viewport_if_subscribed() {
            return;
        }
        let deadline = Instant::now() + ATTACH_PREPARE_TIMEOUT;
        let (reply_tx, reply_rx) = mpsc::channel();
        self.inbox.send_control(Msg::ResizeRemoteSync {
            cols,
            rows,
            reply: reply_tx,
        });
        let remaining = deadline.saturating_duration_since(Instant::now());
        if let Ok(Some(after_rev)) = reply_rx.recv_timeout(remaining) {
            self.wait_for_resize_redraw(after_rev, deadline);
        }
    }

    /// Reclaim viewport ownership for the desktop after direct user interaction
    /// (click, key, scroll, IME) while a remote client may still be attached.
    /// Returns `true` if the viewport was reclaimed and resized to desktop size.
    pub fn reclaim_desktop_viewport(&self, cols: u16, rows: u16, cell_w: u32, cell_h: u32) -> bool {
        if cols == 0 || rows == 0 {
            return false;
        }
        if !self
            .live
            .remote_viewport_active
            .swap(false, Ordering::AcqRel)
        {
            return false;
        }
        self.live.set_desktop_size(cols, rows, cell_w, cell_h);
        self.resize(cols, rows, cell_w, cell_h);
        true
    }

    /// The per-pane token that authenticates `kumu-session:` reports from this
    /// terminal's hooks and extensions.
    pub fn session_token(&self) -> &str {
        &self.live.session_token
    }

    /// The shown title the program set with OSC 0/2, without copying the
    /// screen. It reads the way [`Snapshot::label`] does: transient spinner and
    /// status prefixes are removed, and the command is used when no title was
    /// set.
    pub fn label(&self) -> String {
        let screen = self.live.screen.lock().unwrap_or_else(|e| e.into_inner());
        let title = crate::term::shown_title(&screen.title);
        if !title.is_empty() {
            return title;
        }
        screen.command.clone()
    }

    /// Consume attention separately from the screen so redraws cannot replay it.
    pub fn take_notification(&self) -> Option<TermNotification> {
        self.live
            .notifications
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .pop_front()
    }

    /// Consume the next aggregated OSC 7501 program status report, if any.
    pub fn take_program_status(&self) -> Option<TermProgramStatus> {
        self.live
            .program_statuses
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .pop_front()
    }

    /// Clear any queued and retained OSC 7501 program status records.
    pub fn reset_program_status(&self) {
        self.live
            .program_statuses
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        self.inbox.send_control(Msg::ResetProgramStatus);
    }

    /// Consume the latest OSC clipboard write request, if any.
    pub fn take_clipboard_write(&self) -> Option<String> {
        self.live
            .clipboard
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
    }

    /// The pid of the PTY child, once it has spawned.
    pub fn child_pid(&self) -> Option<u32> {
        let pid = self.live.pid.load(Ordering::Acquire);
        (pid != 0).then_some(pid as u32)
    }

    /// The UI has started handling a wake. A publish that arrives after this
    /// sends another one.
    pub fn wake_handled(&self) {
        self.live.queued.store(false, Ordering::SeqCst);
    }

    pub fn key(&self, input: KeyInput) {
        self.inbox.send_control(Msg::Key(input));
    }

    /// Write raw bytes to the PTY (finished IME text).
    pub fn write(&self, bytes: impl Into<Vec<u8>>) {
        let bytes = bytes.into();
        if !bytes.is_empty() {
            self.inbox.send_control(Msg::Write(bytes));
        }
    }

    /// Paste clipboard text, framed for the program's bracketed paste mode.
    pub fn paste(&self, text: impl Into<Vec<u8>>) {
        let text = text.into();
        if !text.is_empty() {
            self.inbox.send_control(Msg::Paste(text));
        }
    }

    pub fn mouse(&self, input: MouseInput) {
        self.inbox.send_control(Msg::Mouse(input));
    }

    /// Drive a selection gesture. On [`SelectStep::Release`], returns the
    /// selected text (copy-on-select) once the session thread applies it.
    ///
    /// This blocks until the session thread replies (or 200ms), so call it
    /// from a background task, not from event dispatch.
    #[allow(clippy::too_many_arguments)]
    pub fn select(
        &self,
        step: SelectStep,
        col: u16,
        row: u16,
        x: f32,
        y: f32,
        cell_w: f32,
        height: f32,
    ) -> Option<String> {
        let (reply, wait) = if matches!(step, SelectStep::Release) {
            let (tx, rx) = mpsc::channel();
            (Some(tx), Some(rx))
        } else {
            (None, None)
        };
        self.inbox.send_control(Msg::Select {
            step,
            col,
            row,
            x,
            y,
            cell_w,
            height,
            reply,
        });
        wait.and_then(|rx| rx.recv_timeout(SELECT_TIMEOUT).ok())
            .flatten()
    }

    pub fn clear_selection(&self) {
        self.inbox.send_control(Msg::ClearSelection);
    }

    /// Cancel an in-flight selection gesture and stop any active autoscroll.
    pub fn reset_selection_gesture(&self) {
        self.inbox.send_control(Msg::ResetSelectionGesture);
    }

    /// Scroll the primary viewport during an active selection drag and extend
    /// the selection to the pointer in one step (never forwards wheel events to
    /// mouse-tracking programs).
    #[allow(clippy::too_many_arguments)]
    pub fn select_scroll(
        &self,
        lines: isize,
        col: u16,
        row: u16,
        x: f32,
        y: f32,
        cell_w: f32,
        height: f32,
    ) {
        if lines == 0 {
            return;
        }
        self.inbox.send_control(Msg::SelectScroll {
            lines,
            col,
            row,
            x,
            y,
            cell_w,
            height,
        });
    }

    /// The OSC 8 hyperlink on a viewport cell, with the cells it covers.
    ///
    /// Blocks until the session thread answers, so callers run on a background
    /// task; a terminal busy with output drops the probe instead of holding the
    /// pointer.
    pub fn hyperlink_at(&self, col: u16, row: u16) -> Option<Hyperlink> {
        let (tx, rx) = mpsc::channel();
        self.inbox.send_control(Msg::HyperlinkAt {
            col,
            row,
            reply: tx,
        });
        rx.recv_timeout(LINK_TIMEOUT).ok().flatten()
    }

    /// Search the terminal for `needle` and select the newest match. An empty
    /// needle closes the find bar's highlights.
    pub fn search_set(&self, needle: impl Into<String>) {
        self.inbox.send_control(Msg::SearchSet(needle.into()));
    }

    /// Move the selected match toward older (`older`) or newer content.
    pub fn search_step(&self, older: bool) {
        self.inbox.send_control(Msg::SearchStep { older });
    }

    pub fn search_clear(&self) {
        self.inbox.send_control(Msg::SearchClear);
    }

    /// Currently selected plain text, if any.
    pub fn selection_text(&self) -> Option<String> {
        let (tx, rx) = mpsc::channel();
        self.inbox.send_control(Msg::SelectionText(tx));
        rx.recv_timeout(CONTENT_TIMEOUT).ok().flatten()
    }

    /// The screen and up to `history` rows of scrollback, as plain text.
    pub fn content(&self, history: usize) -> Option<String> {
        let (tx, rx) = mpsc::channel();
        self.inbox.send_control(Msg::Content { history, reply: tx });
        rx.recv_timeout(CONTENT_TIMEOUT).ok().flatten()
    }

    /// Monotonic count of snapshots published by this terminal thread.
    pub fn frame_rev(&self) -> u64 {
        self.live.frame_rev.load(Ordering::Acquire)
    }

    pub fn scroll(&self, lines: isize, x: f32, y: f32, cell_w: f32, cell_h: f32, mods: MouseMods) {
        if lines == 0 {
            return;
        }
        self.inbox.send_control(Msg::Scroll {
            lines,
            x,
            y,
            cell_w,
            cell_h,
            mods,
        });
    }

    /// Execute a control-socket scroll on the session thread, returning how far
    /// the primary viewport moved (or whether a TUI redraw should be awaited).
    pub fn scroll_control(
        &self,
        lines: isize,
        col: Option<u16>,
        row: Option<u16>,
    ) -> Option<ScrollOutcome> {
        if lines == 0 {
            return Some(ScrollOutcome {
                moved: Some(0),
                wait_redraw: false,
            });
        }
        let (tx, rx) = mpsc::channel();
        self.inbox.send_control(Msg::ScrollControl {
            lines,
            col,
            row,
            reply: tx,
        });
        rx.recv_timeout(CONTENT_TIMEOUT).ok()
    }

    pub fn resize(&self, cols: u16, rows: u16, cell_w: u32, cell_h: u32) {
        self.inbox.send_control(Msg::Resize {
            cols,
            rows,
            cell_w,
            cell_h,
        });
    }

    pub fn set_colors(&self, colors: TermColors) {
        self.inbox.send_control(Msg::Colors(colors));
    }
}

/// What a terminal thread needs at start: the command, where it runs, and the
/// labels its snapshots carry.
struct Launch {
    /// Pane this process belongs to, exported as `KUMU_PANE`.
    pane: Option<u64>,
    program: String,
    args: Vec<String>,
    cwd: PathBuf,
    command: String,
    cwd_text: String,
    colors: TermColors,
    session_token: String,
}

fn run(launch: Launch, inbox: Arc<Inbox>, live: Arc<Live>) {
    let Launch {
        pane,
        program,
        args,
        cwd,
        command,
        cwd_text,
        colors,
        session_token,
    } = launch;
    let size = PtySize {
        rows: 24,
        cols: 80,
        pixel_width: 80 * 8,
        pixel_height: 24 * 16,
    };
    let mut pty = match pty::open(&program, &args, &cwd, size, pane, &session_token) {
        Ok(pty) => pty,
        Err(error) => {
            let mut snapshot = Snapshot::blank_with(&command, &cwd_text, colors.fg, colors.bg);
            snapshot.exited = true;
            snapshot.spawn_error = Some(error.to_string());
            live.publish(snapshot, true);
            inbox.close();
            return;
        }
    };
    if let Some(pid) = pty.child.process_id() {
        live.pid.store(pid as u64, Ordering::Release);
    }
    let mut reader = std::mem::replace(&mut pty.reader, Box::new(std::io::empty()));
    let mut writer = std::mem::replace(&mut pty.writer, Box::new(std::io::sink()));
    let (write_tx, write_rx) = mpsc::sync_channel::<Vec<u8>>(PTY_WRITE_QUEUE);
    let _ = std::thread::Builder::new()
        .name("kumu-pty-write".into())
        .spawn(move || {
            while let Ok(bytes) = write_rx.recv() {
                if writer.write_all(&bytes).is_err() || writer.flush().is_err() {
                    break;
                }
            }
        });

    let reader_inbox = Arc::clone(&inbox);
    let _ = std::thread::Builder::new()
        .name("kumu-pty".into())
        .spawn(move || read_pty(&mut reader, &reader_inbox));

    let vt = match Vt::with_colors(80, 24, colors) {
        Ok(vt) => vt,
        Err(error) => {
            // The emulator could not be created, so the pane has no way to
            // draw this process. Report it like any other spawn failure and
            // stop the child instead of leaving an unusable thread around.
            let mut snapshot = Snapshot::blank_with(&command, &cwd_text, colors.fg, colors.bg);
            snapshot.exited = true;
            snapshot.spawn_error = Some(error);
            live.publish(snapshot, true);
            inbox.close();
            terminate_process_group(&mut pty.child);
            return;
        }
    };
    let mut session = Running {
        pty,
        write_tx,
        vt,
        command,
        cwd: cwd_text,
        exited: false,
        autoscroll: None,
        live,
    };
    session.vt.resize(80, 24, 8, 16);
    session.publish(false);

    session.pump(&inbox);
    inbox.close();
    drop(session.write_tx);
    terminate_process_group(&mut session.pty.child);
}

fn read_pty(reader: &mut dyn Read, inbox: &Inbox) {
    let mut buf = [0u8; 8192];
    loop {
        match reader.read(&mut buf) {
            Ok(0) => {
                inbox.push_eof();
                break;
            }
            Ok(n) => {
                if !inbox.push_pty(buf[..n].to_vec()) {
                    break;
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => {
                inbox.push_eof();
                break;
            }
        }
    }
}

/// Slowest and fastest intervals (ms) between single-row selection autoscroll ticks.
const AUTOSCROLL_MAX_MS: f32 = 70.0;
const AUTOSCROLL_MIN_MS: f32 = 14.0;
/// Distance outside the grid (in logical pixels) where autoscroll reaches top speed.
const AUTOSCROLL_MAX_DISTANCE: f32 = 200.0;
/// Stop ticking after this many consecutive ticks without a viewport offset change
/// (for example at the scrollback limit or if a release event was swallowed).
const AUTOSCROLL_MAX_STALLED_TICKS: u8 = 30;

#[derive(Clone, Copy)]
struct Autoscroll {
    col: u16,
    row: u16,
    x: f32,
    y: f32,
    cell_w: f32,
    height: f32,
    due: Instant,
    stalled_ticks: u8,
}

fn autoscroll_interval(y: f32, height: f32) -> Duration {
    let overshoot = if y < 0.0 {
        -y
    } else if y > height {
        y - height
    } else {
        0.0
    };
    let t = (overshoot / AUTOSCROLL_MAX_DISTANCE).clamp(0.0, 1.0);
    Duration::from_millis(
        (AUTOSCROLL_MAX_MS - (AUTOSCROLL_MAX_MS - AUTOSCROLL_MIN_MS) * t).round() as u64,
    )
}

fn min_wait(a: Option<Duration>, b: Option<Duration>) -> Option<Duration> {
    match (a, b) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, b) => a.or(b),
    }
}

struct Running {
    pty: Pty,
    write_tx: SyncSender<Vec<u8>>,
    vt: Vt,
    command: String,
    cwd: String,
    exited: bool,
    autoscroll: Option<Autoscroll>,
    live: Arc<Live>,
}

impl Running {
    fn build_pty_subscription(&mut self) -> PtySubscription {
        let snapshot = self.vt.snapshot(&self.command, &self.cwd, self.exited);
        let cols = snapshot
            .cells
            .first()
            .map(|row| row.len() as u16)
            .unwrap_or(80);
        let rows = snapshot.rows;
        // On primary screens, prepend recent scrollback so mobile users can
        // scroll back to the start of long agent output; alt-screen TUIs
        // stay on the exact viewport snapshot.
        const REMOTE_ATTACH_SCROLLBACK_ROWS: usize = 1_500;
        const MAX_REMOTE_SNAPSHOT_BYTES: usize = 512 * 1024;
        let initial_ansi = self
            .vt
            .remote_attach_ansi(REMOTE_ATTACH_SCROLLBACK_ROWS, MAX_REMOTE_SNAPSHOT_BYTES)
            .unwrap_or_else(|| snapshot.to_ansi());
        let (tx, rx) = mpsc::sync_channel(PTY_SUBSCRIBER_QUEUE);
        let lease = self.live.add_pty_subscriber(tx);
        PtySubscription {
            cols,
            rows,
            initial_ansi,
            rx,
            lease,
        }
    }

    fn write_pty(&self, bytes: Vec<u8>) {
        if !bytes.is_empty() {
            // Never block `kumu-term` on a wedged child's stdin.
            let _ = self.write_tx.try_send(bytes);
        }
    }

    fn encode_wheel_mouse(
        &mut self,
        lines: isize,
        x: f32,
        y: f32,
        cell_w: f32,
        cell_h: f32,
        mods: MouseMods,
    ) -> Vec<u8> {
        let button = if lines < 0 {
            super::vt::MouseButton::WheelUp
        } else {
            super::vt::MouseButton::WheelDown
        };
        let mut out = Vec::new();
        for _ in 0..lines.unsigned_abs() {
            out.extend(self.vt.encode_mouse(MouseInput {
                action: super::vt::MouseAction::Press,
                button: Some(button),
                x,
                y,
                cell_w,
                cell_h,
                any_pressed: false,
                mods,
            }));
        }
        out
    }

    fn autoscroll_wait(&self) -> Option<Duration> {
        self.autoscroll
            .map(|state| state.due.saturating_duration_since(Instant::now()))
    }

    fn tick_autoscroll(&mut self) -> bool {
        let Some(mut state) = self.autoscroll else {
            return false;
        };
        if self.vt.is_held() {
            // Defer autoscroll while a synchronized-output hold freezes the frame.
            let defer = self
                .vt
                .hold_wait()
                .unwrap_or_else(|| autoscroll_interval(state.y, state.height));
            state.due = Instant::now() + defer;
            self.autoscroll = Some(state);
            return false;
        }
        let prev_offset = self.vt.scrollbar().map(|b| b.offset);
        let _produced = self.vt.autoscroll_tick(
            state.col,
            state.row,
            state.x,
            state.y,
            state.cell_w,
            state.height,
        );
        let next_offset = self.vt.scrollbar().map(|b| b.offset);
        let scrolled = prev_offset != next_offset;
        if !self.vt.autoscroll_active() {
            self.autoscroll = None;
        } else if !scrolled {
            state.stalled_ticks = state.stalled_ticks.saturating_add(1);
            if state.stalled_ticks >= AUTOSCROLL_MAX_STALLED_TICKS {
                self.autoscroll = None;
            } else {
                state.due = Instant::now() + autoscroll_interval(state.y, state.height);
                self.autoscroll = Some(state);
            }
        } else {
            state.stalled_ticks = 0;
            state.due = Instant::now() + autoscroll_interval(state.y, state.height);
            self.autoscroll = Some(state);
        }
        if scrolled {
            self.publish(false);
            true
        } else {
            false
        }
    }

    fn pump(&mut self, inbox: &Inbox) {
        loop {
            if self.autoscroll.is_some_and(|a| Instant::now() >= a.due) {
                self.tick_autoscroll();
            }
            let wait = min_wait(self.vt.hold_wait(), self.autoscroll_wait());
            let work = inbox.next(wait);
            match work {
                NextWork::Timeout => {
                    let mut published = false;
                    if self.autoscroll.is_some_and(|a| Instant::now() >= a.due) {
                        published = self.tick_autoscroll();
                    }
                    if !published && self.vt.hold_wait().is_some_and(|w| w.is_zero()) {
                        self.publish(false);
                    }
                }
                NextWork::PtyBatch(chunks) => {
                    let started = Instant::now();
                    let mut iter = chunks.into_iter();
                    while let Some(chunk) = iter.next() {
                        self.live.broadcast_pty(&chunk);
                        self.vt.write(&chunk);
                        self.flush_replies();
                        if started.elapsed() >= MAX_BATCH_TIME {
                            let rest: Vec<Vec<u8>> = iter.collect();
                            if !rest.is_empty() {
                                inbox.requeue_pty_front(rest);
                            }
                            break;
                        }
                    }
                    if self.vt.is_held() {
                        // A synchronized-output hold freezes the frame; still
                        // deliver notifications, OSC 7501 statuses, and
                        // clipboard writes without taking a redundant snapshot.
                        if self.drain_notifications()
                            | self.drain_program_statuses()
                            | self.drain_clipboard()
                        {
                            self.live.wake_for_effect();
                        }
                    } else {
                        self.publish(false);
                    }
                }
                NextWork::Control(Msg::Key(input)) => {
                    let bytes = self.vt.encode_input(&input);
                    self.send_user_input(bytes);
                }
                NextWork::Control(Msg::Write(bytes)) => {
                    self.send_user_input(bytes);
                }
                NextWork::Control(Msg::Paste(text)) => {
                    let bytes = self.vt.encode_paste(&text);
                    self.send_user_input(bytes);
                }
                NextWork::Control(Msg::Mouse(input)) => {
                    let bytes = self.vt.encode_mouse(input);
                    self.write_pty(bytes);
                }
                NextWork::Control(Msg::Select {
                    step,
                    col,
                    row,
                    x,
                    y,
                    cell_w,
                    height,
                    reply,
                }) => {
                    self.vt.select(step, col, row, x, y, cell_w, height);
                    match step {
                        SelectStep::Drag if self.vt.autoscroll_active() => {
                            let next_due = Instant::now() + autoscroll_interval(y, height);
                            let due = self
                                .autoscroll
                                .map_or(next_due, |prev| prev.due.min(next_due));
                            self.autoscroll = Some(Autoscroll {
                                col,
                                row,
                                x,
                                y,
                                cell_w,
                                height,
                                due,
                                stalled_ticks: 0,
                            });
                        }
                        // Press, Release, or an in-bounds Drag ends autoscroll.
                        _ => {
                            self.autoscroll = None;
                        }
                    }
                    self.publish(false);
                    if let Some(reply) = reply {
                        let _ = reply.send(self.vt.selection_text());
                    }
                }
                NextWork::Control(Msg::ClearSelection) => {
                    self.autoscroll = None;
                    if self.vt.clear_selection() {
                        self.publish(false);
                    }
                }
                NextWork::Control(Msg::ResetSelectionGesture) => {
                    self.autoscroll = None;
                    self.vt.reset_selection_gesture();
                }
                NextWork::Control(Msg::SelectScroll {
                    lines,
                    col,
                    row,
                    x,
                    y,
                    cell_w,
                    height,
                }) => {
                    if !self.vt.alt_screen() {
                        self.vt.scroll_viewport(lines);
                        self.vt
                            .select(SelectStep::Drag, col, row, x, y, cell_w, height);
                        self.publish(false);
                    }
                }
                NextWork::Control(Msg::SelectionText(reply)) => {
                    let _ = reply.send(self.vt.selection_text());
                }
                NextWork::Control(Msg::HyperlinkAt { col, row, reply }) => {
                    let _ = reply.send(self.vt.hyperlink_at(col, row));
                }
                NextWork::Control(Msg::SearchSet(needle)) => {
                    self.vt.search_set(&needle);
                    self.publish(false);
                }
                NextWork::Control(Msg::SearchStep { older }) => {
                    self.vt.search_step(older);
                    self.publish(false);
                }
                NextWork::Control(Msg::SearchClear) => {
                    if self.vt.search_clear() {
                        self.publish(false);
                    }
                }
                NextWork::Control(Msg::Content { history, reply }) => {
                    let _ = reply.send(Some(self.vt.content_text(history)));
                }
                NextWork::Control(Msg::PrepareRemoteAttachResize { cols, rows, reply }) => {
                    let cur_cols = self.vt.cols();
                    let cur_rows = self.vt.rows();
                    let (cell_w, cell_h) = self.vt.cell_pixel_size();
                    let (cell_w, cell_h) = (cell_w.max(1.0) as u32, cell_h.max(1.0) as u32);
                    if !self.exited {
                        self.live
                            .init_desktop_size_if_unset(cur_cols, cur_rows, cell_w, cell_h);
                    }
                    let cols = cols.max(1);
                    let rows = rows.max(1);
                    if self.exited || (cols == cur_cols && rows == cur_rows) {
                        let sub = self.build_pty_subscription();
                        let _ = reply.send(AttachPrepare::Ready(sub));
                    } else {
                        self.apply_resize(cols, rows, cell_w, cell_h);
                        let after_rev = self.live.frame_rev.load(Ordering::Acquire);
                        let _ = reply.send(AttachPrepare::Resized { after_rev });
                    }
                }
                NextWork::Control(Msg::SubscribePty { reply }) => {
                    let sub = self.build_pty_subscription();
                    let _ = reply.send(sub);
                }
                NextWork::Control(Msg::Scroll {
                    lines,
                    x,
                    y,
                    cell_w,
                    cell_h,
                    mods,
                }) => {
                    if self.vt.mouse_tracking() {
                        let out = self.encode_wheel_mouse(lines, x, y, cell_w, cell_h, mods);
                        self.write_pty(out);
                    } else if self.vt.alt_screen() {
                        let bytes = self.vt.encode_scroll_keys(lines < 0, lines.unsigned_abs());
                        self.write_pty(bytes);
                    } else {
                        self.vt.scroll_viewport(lines);
                        self.publish(false);
                    }
                }
                NextWork::Control(Msg::ScrollControl {
                    lines,
                    col,
                    row,
                    reply,
                }) => {
                    let outcome = if self.vt.mouse_tracking() {
                        let cols = self.vt.cols().max(1);
                        let rows = self.vt.rows().max(1);
                        let cell_col = col.unwrap_or(cols / 3).min(cols - 1);
                        let cell_row = row.unwrap_or(rows / 2).min(rows - 1);
                        let (cw, ch) = self.vt.cell_pixel_size();
                        let x = f32::from(cell_col) * cw + cw * 0.5;
                        let y = f32::from(cell_row) * ch + ch * 0.5;
                        let out =
                            self.encode_wheel_mouse(lines, x, y, cw, ch, MouseMods::default());
                        self.write_pty(out);
                        ScrollOutcome {
                            moved: None,
                            wait_redraw: true,
                        }
                    } else if self.vt.alt_screen() {
                        let count = lines.unsigned_abs().min(MAX_ALT_SCREEN_SCROLL_KEYS);
                        let bytes = self.vt.encode_scroll_keys(lines < 0, count);
                        self.write_pty(bytes);
                        ScrollOutcome {
                            moved: None,
                            wait_redraw: true,
                        }
                    } else {
                        let before = self.vt.scrollbar().map(|b| b.offset);
                        self.vt.scroll_viewport(lines);
                        let after = self.vt.scrollbar().map(|b| b.offset);
                        self.publish(false);
                        let moved = before
                            .zip(after)
                            .and_then(|(b, a)| i32::try_from(a as i64 - b as i64).ok());
                        ScrollOutcome {
                            moved,
                            wait_redraw: false,
                        }
                    };
                    let _ = reply.send(outcome);
                }
                NextWork::Control(Msg::Resize {
                    cols,
                    rows,
                    cell_w,
                    cell_h,
                }) => {
                    self.apply_resize(cols, rows, cell_w, cell_h);
                }
                NextWork::Control(Msg::ResizeRemote { cols, rows }) => {
                    self.apply_remote_resize(cols, rows);
                }
                NextWork::Control(Msg::ResizeRemoteSync { cols, rows, reply }) => {
                    let after_rev = self.apply_remote_resize(cols, rows);
                    let _ = reply.send(after_rev);
                }
                NextWork::Control(Msg::RestoreDesktop) => {
                    if !self.exited
                        && !self.live.has_remote_viewport()
                        && let Some((cols, rows, cell_w, cell_h)) = self.live.desktop_size()
                    {
                        let (cur_w, cur_h) = self.vt.cell_pixel_size();
                        let cell_changed = (cell_w > 0 && cell_w != cur_w.max(1.0) as u32)
                            || (cell_h > 0 && cell_h != cur_h.max(1.0) as u32);
                        if cols != self.vt.cols() || rows != self.vt.rows() || cell_changed {
                            self.apply_resize(cols, rows, cell_w, cell_h);
                        }
                    }
                }
                NextWork::Control(Msg::Colors(colors)) => {
                    self.vt.set_colors(colors);
                    self.publish(false);
                }
                NextWork::Control(Msg::ResetProgramStatus) => {
                    self.vt.clear_program_status();
                    self.live
                        .program_statuses
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .clear();
                }
                NextWork::Eof => {
                    self.exited = true;
                    self.publish(true);
                    break;
                }
                NextWork::Shutdown => break,
            }
        }
    }

    fn send_user_input(&mut self, bytes: Vec<u8>) {
        self.autoscroll = None;
        let cleared = self.vt.clear_selection();
        let scrolled = !bytes.is_empty() && self.vt.scroll_viewport_bottom();
        if cleared || scrolled {
            self.publish(false);
        }
        self.write_pty(bytes);
    }

    fn apply_remote_resize(&mut self, cols: u16, rows: u16) -> Option<u64> {
        if self.exited {
            return None;
        }
        let cols = cols.max(1);
        let rows = rows.max(1);
        if cols == self.vt.cols() && rows == self.vt.rows() {
            return None;
        }
        let (cell_w, cell_h) = self.vt.cell_pixel_size();
        let (cell_w, cell_h) = (cell_w.max(1.0) as u32, cell_h.max(1.0) as u32);
        self.live
            .init_desktop_size_if_unset(self.vt.cols(), self.vt.rows(), cell_w, cell_h);
        self.apply_resize(cols, rows, 0, 0);
        Some(self.live.frame_rev.load(Ordering::Acquire))
    }

    fn apply_resize(&mut self, cols: u16, rows: u16, cell_w: u32, cell_h: u32) {
        if cols != self.vt.cols() || rows != self.vt.rows() {
            self.autoscroll = None;
        }
        let (fallback_w, fallback_h) = self.vt.cell_pixel_size();
        let cell_w = if cell_w == 0 {
            fallback_w.max(1.0) as u32
        } else {
            cell_w
        };
        let cell_h = if cell_h == 0 {
            fallback_h.max(1.0) as u32
        } else {
            cell_h
        };
        let _ = self.pty.master.resize(PtySize {
            rows,
            cols,
            pixel_width: u16::try_from(cell_w)
                .unwrap_or(u16::MAX)
                .saturating_mul(cols),
            pixel_height: u16::try_from(cell_h)
                .unwrap_or(u16::MAX)
                .saturating_mul(rows),
        });
        self.vt.resize(cols, rows, cell_w, cell_h);
        self.flush_replies();
        self.publish(false);
    }

    fn flush_replies(&mut self) {
        let replies = self.vt.take_replies();
        self.write_pty(replies);
    }

    fn drain_notifications(&mut self) -> bool {
        let mut any = false;
        let mut pending = self
            .live
            .notifications
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        while let Some(notification) = self.vt.take_notification() {
            if pending.len() == MAX_NOTIFICATIONS {
                pending.pop_front();
            }
            pending.push_back(notification);
            any = true;
        }
        any
    }

    fn drain_program_statuses(&mut self) -> bool {
        let mut any = false;
        let mut pending = self
            .live
            .program_statuses
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        while let Some(status) = self.vt.take_program_status() {
            if pending.len() == MAX_PROGRAM_STATUSES {
                pending.pop_front();
            }
            pending.push_back(status);
            any = true;
        }
        any
    }

    fn drain_clipboard(&mut self) -> bool {
        let Some(text) = self.vt.take_clipboard_write() else {
            return false;
        };
        *self
            .live
            .clipboard
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(text);
        true
    }

    fn publish(&mut self, force_wake: bool) {
        let got_notification = self.drain_notifications();
        let got_program_status = self.drain_program_statuses();
        let got_clipboard = self.drain_clipboard();
        // A running find bar has to see new output and viewport scrolls; with
        // no needle this is a no-op.
        self.vt.search_feed();
        self.live.publish(
            self.vt.snapshot(&self.command, &self.cwd, self.exited),
            force_wake || got_notification || got_program_status || got_clipboard,
        );
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::*;

    fn wait_text(term: &Term, needle: &str) -> String {
        let start = Instant::now();
        loop {
            let text = term.snapshot().plain_text();
            if text.contains(needle) {
                return text;
            }
            if start.elapsed() > Duration::from_secs(3) {
                return text;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn arbitrary_launch_commands_keep_arguments_and_inherit_only_terminal_identity() {
        let (term, _wake) = Term::launch(
            "/bin/sh".into(),
            vec![
                "-c".into(),
                r#"printf 'ARG=<%s>\n' "$@"; printf 'IDENTITY=%s\n' "$KUMU_TERMINAL"; printf 'PROGRAM=%s\n' "$TERM_PROGRAM"; printf 'TTY=%s\n' "$KUMU_TTY"; test -w "$KUMU_TTY" && echo tty-writable; echo identity-ready"#.into(),
                "custom-script".into(),
                "--settings".into(),
                "value with spaces".into(),
            ],
            std::env::temp_dir(),
            TermColors::default(),
        );
        let text = wait_text(&term, "identity-ready");
        assert!(text.contains("ARG=<--settings>"), "{text}");
        assert!(text.contains("ARG=<value with spaces>"), "{text}");
        assert!(text.contains("IDENTITY=1"), "{text}");
        assert!(text.contains("PROGRAM=kumu"), "{text}");
        assert!(text.contains("TTY=/dev/"), "{text}");
        assert!(text.contains("tty-writable"), "{text}");
    }

    #[test]
    fn pty_notifications_are_consumed_once_in_order_and_survive_screen_reads() {
        let (term, _wake) = Term::launch(
            "/bin/sh".into(),
            vec![
                "-c".into(),
                r"printf '\033]9;first\007\033]9;second\007'; echo notifications-sent; sleep 1"
                    .into(),
            ],
            std::env::temp_dir(),
            TermColors::default(),
        );
        assert!(wait_text(&term, "notifications-sent").contains("notifications-sent"));
        term.snapshot();
        term.resize(90, 30, 8, 16);
        assert_eq!(term.take_notification().expect("first").body, "first");
        assert_eq!(term.take_notification().expect("second").body, "second");
        assert_eq!(term.take_notification(), None);
    }

    #[test]
    fn pty_osc52_clipboard_write_reaches_term() {
        let (term, _wake) = Term::launch(
            "/bin/sh".into(),
            vec![
                "-c".into(),
                r"printf '\033]52;c;aGVsbG8tc3No\007'; echo clipboard-sent; sleep 1".into(),
            ],
            std::env::temp_dir(),
            TermColors::default(),
        );
        assert!(wait_text(&term, "clipboard-sent").contains("clipboard-sent"));
        assert_eq!(term.take_clipboard_write().as_deref(), Some("hello-ssh"));
        assert_eq!(term.take_clipboard_write(), None);
    }

    #[test]
    fn dropping_a_clone_leaves_the_process_running() {
        let (term, _wake) = Term::launch(
            "/bin/sh".into(),
            vec!["-c".into(), "sleep 0.3; echo still-alive".into()],
            std::env::temp_dir(),
            TermColors::default(),
        );
        drop(term.clone());
        let text = wait_text(&term, "still-alive");
        assert!(text.contains("still-alive"), "grid was:\n{text}");
    }

    #[test]
    fn dropping_a_terminal_kills_background_children_in_its_process_group() {
        let dir = std::env::temp_dir().join(format!(
            "kumu-term-group-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let pid_file = dir.join("child.pid");
        // The outer shell exits on SIGHUP while its child ignores HUP and
        // would outlive it unless the whole process group is killed.
        let (term, _wake) = Term::launch(
            "/bin/sh".into(),
            vec![
                "-c".into(),
                format!(
                    "'/bin/sh' -c 'trap \"\" HUP; sleep 30' & echo $! > '{}'; echo group-ready; wait",
                    pid_file.display()
                ),
            ],
            std::env::temp_dir(),
            TermColors::default(),
        );
        let text = wait_text(&term, "group-ready");
        assert!(text.contains("group-ready"), "grid was:\n{text}");
        let child_pid: i32 = std::fs::read_to_string(&pid_file)
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        drop(term);
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let alive = unsafe { libc::kill(child_pid, 0) == 0 };
            if !alive {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "background child {child_pid} survived its terminal"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    /// The address a pane talks to comes from the app that spawned it, not
    /// from a global default. A pane that cannot name its instance is exactly
    /// the bug behind #64.
    #[test]
    fn a_pane_is_told_which_control_socket_its_app_serves() {
        let expected = crate::control::app_socket_path();
        assert!(
            !expected.as_os_str().is_empty(),
            "the test needs HOME so the app has an address"
        );
        let (term, _wake) = Term::launch(
            "/bin/sh".into(),
            vec![
                "-c".into(),
                "printf 'SOCK=%s\\n' \"$KUMU_CONTROL_SOCKET\"".into(),
            ],
            std::env::temp_dir(),
            TermColors::default(),
        );
        let text = wait_text(&term, "SOCK=");
        assert!(
            text.contains(&format!("SOCK={}", expected.display())),
            "grid was:\n{text}"
        );
    }

    #[test]
    fn a_resize_is_what_the_process_measures() {
        let (term, _wake) = Term::launch(
            "/bin/sh".into(),
            vec!["-c".into(), "sleep 0.4; stty size".into()],
            std::env::temp_dir(),
            TermColors::default(),
        );
        term.resize(40, 12, 8, 16);
        let text = wait_text(&term, "12 40");
        assert!(text.contains("12 40"), "grid was:\n{text}");
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn zsh_tab_completion_lists_command_candidates() {
        let (term, _wake) = Term::launch(
            "/bin/zsh".into(),
            vec!["-f".into(), "-i".into()],
            std::env::temp_dir(),
            TermColors::default(),
        );
        // A deterministic command-specific completer exercises the same ZLE
        // path as the user's z plugin, without loading their shell config.
        term.write(concat!(
            "autoload -Uz compinit; compinit -D; ",
            "unsetopt menucomplete; setopt autolist; ",
            "bindkey '^I' complete-word; ",
            "_kumu_z() { compadd -- kumu-alpha kumu-beta; }; ",
            "compdef _kumu_z z; PS1='kumu> '; ",
            "printf '\\nCOMPLETION_%s\\n' READY\n",
        ));
        let text = wait_text(&term, "COMPLETION_READY");
        assert!(text.contains("COMPLETION_READY"), "grid was:\n{text}");
        term.write(b"z kumu-");
        for _ in 0..2 {
            term.key(KeyInput {
                key: "tab".into(),
                key_char: Some("\t".into()),
                shift: false,
                control: false,
                alt: false,
            });
        }
        let text = wait_text(&term, "kumu-alpha  kumu-beta");
        assert!(
            text.lines()
                .any(|line| line.trim() == "kumu-alpha  kumu-beta"),
            "completion candidates were not listed:\n{text}"
        );
    }

    #[test]
    fn a_find_needle_highlights_matches_on_the_live_terminal() {
        let (term, _wake) = Term::launch(
            "/bin/sh".into(),
            vec![
                "-c".into(),
                "printf 'alpha\\nbeta\\nalpha\\n'; sleep 2".into(),
            ],
            std::env::temp_dir(),
            TermColors::default(),
        );
        assert!(wait_text(&term, "beta").contains("beta"));
        term.search_set("alpha");
        let start = Instant::now();
        let search = loop {
            if let Some(search) = term.snapshot().search
                && search.total == 2
            {
                break search;
            }
            assert!(
                start.elapsed() < Duration::from_secs(3),
                "find needle never reached the terminal"
            );
            std::thread::sleep(Duration::from_millis(20));
        };
        assert_eq!(search.selected, Some(0));
        assert!(!search.hits.is_empty());
        term.search_clear();
        let start = Instant::now();
        while term.snapshot().search.is_some() {
            assert!(
                start.elapsed() < Duration::from_secs(3),
                "clearing the needle left highlights"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn exiting_one_shell_leaves_the_other() {
        let (program, args) = crate::term::default_shell();
        let (a, _wa) = Term::launch(
            program.clone(),
            args.clone(),
            std::env::temp_dir(),
            TermColors::default(),
        );
        let (b, _wb) = Term::launch(program, args, std::env::temp_dir(), TermColors::default());
        std::thread::sleep(Duration::from_millis(200));
        assert!(!a.snapshot().exited);
        assert!(!b.snapshot().exited);
        a.write(b"exit\n");
        let start = Instant::now();
        while !a.snapshot().exited && start.elapsed() < Duration::from_secs(3) {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(a.snapshot().exited, "A should have exited");
        drop(a);
        std::thread::sleep(Duration::from_millis(200));
        assert!(
            !b.snapshot().exited,
            "B must stay alive; grid:\n{}",
            b.snapshot().plain_text()
        );
    }

    #[test]
    fn subscribe_pty_lease_clears_on_drop_and_preserves_alt_screen_and_mouse_modes() {
        let (term, _wake) = Term::launch(
            "/bin/sh".into(),
            vec![
                "-c".into(),
                "printf '\\033[?1049h\\033[?1002h\\033[?1006h\\033[1;1HALT_OK'; sleep 2".into(),
            ],
            std::env::temp_dir(),
            TermColors::default(),
        );
        let text = wait_text(&term, "ALT_OK");
        assert!(text.contains("ALT_OK"), "grid was:\n{text}");
        assert!(!term.has_remote_subscribers());

        let sub = term.subscribe_pty(Some((52, 24)));
        assert!(term.has_remote_subscribers());
        let ansi = String::from_utf8(sub.initial_ansi).expect("utf8");
        assert!(
            ansi.contains("\x1b[?1049h"),
            "expected alt screen enter: {ansi:?}"
        );
        assert!(
            ansi.contains("\x1b[?1002h") && ansi.contains("\x1b[?1006h"),
            "expected mouse tracking modes in initial snapshot: {ansi:?}"
        );
        assert!(
            !ansi.contains("\r\n"),
            "snapshot should use CUP, not CRLF: {ansi:?}"
        );

        drop(sub.lease);
        assert!(!term.has_remote_subscribers());
    }

    #[test]
    fn subscribe_pty_waits_for_sigwinch_redraw_and_preserves_original_dimensions() {
        let (term, _wake) = Term::launch(
            "/bin/sh".into(),
            vec![
                "-c".into(),
                "trap 'printf \"\\033[2J\\033[HRESIZED_OK\"' WINCH; printf 'BEFORE_RESIZE'; sleep 3 & wait; sleep 1".into(),
            ],
            std::env::temp_dir(),
            TermColors::default(),
        );
        let text = wait_text(&term, "BEFORE_RESIZE");
        assert!(text.contains("BEFORE_RESIZE"), "grid was:\n{text}");

        let sub = term.subscribe_pty(Some((52, 24)));
        assert_eq!((sub.cols, sub.rows), (52, 24));
        assert!(term.has_remote_subscribers());

        let ansi = String::from_utf8_lossy(&sub.initial_ansi);
        assert!(
            ansi.contains("RESIZED_OK"),
            "initial snapshot should include post-SIGWINCH redraw, got: {ansi:?}"
        );

        drop(sub.lease);
        assert!(!term.has_remote_subscribers());
    }

    #[test]
    fn remote_reconnect_and_resize_preserve_desktop_size_until_last_lease_drops() {
        let (term, _wake) = Term::launch(
            "/bin/sh".into(),
            vec![
                "-c".into(),
                "trap 'printf \"SIZE=%s\\n\" \"$(stty size)\"' WINCH; printf 'READY\\n'; while true; do sleep 1; done".into(),
            ],
            std::env::temp_dir(),
            TermColors::default(),
        );
        assert!(wait_text(&term, "READY").contains("READY"));

        // Desktop establishes initial viewport.
        term.resize_desktop(120, 35, 8, 16);
        assert!(wait_text(&term, "SIZE=35 120").contains("SIZE=35 120"));

        // First remote client attaches and later sends a remote resize.
        let sub1 = term.subscribe_pty(Some((44, 30)));
        assert!(wait_text(&term, "SIZE=30 44").contains("SIZE=30 44"));

        term.resize_remote(50, 28);
        assert!(wait_text(&term, "SIZE=28 50").contains("SIZE=28 50"));

        // Second remote client reconnects while the first lease is still held:
        // desktop dimensions must not be overwritten with 50x28.
        let sub2 = term.subscribe_pty(Some((50, 28)));
        assert_eq!((sub2.cols, sub2.rows), (50, 28));

        // Desktop window resizes while mobile is attached; remembered for restore.
        term.set_desktop_size(132, 38, 8, 16);

        // Dropping the first lease keeps the second client's viewport intact.
        drop(sub1.lease);
        assert!(term.has_remote_subscribers());
        assert!(term.has_remote_viewport());
        std::thread::sleep(Duration::from_millis(80));
        assert_eq!(term.snapshot().rows, 28);

        // Dropping the last lease automatically restores the latest desktop size.
        drop(sub2.lease);
        assert!(!term.has_remote_subscribers());
        assert!(!term.has_remote_viewport());
        assert!(
            wait_text(&term, "SIZE=38 132").contains("SIZE=38 132"),
            "grid:\n{}",
            term.snapshot().plain_text()
        );
    }

    #[test]
    fn desktop_interaction_reclaims_viewport_and_remote_input_reasserts_it() {
        let (term, _wake) = Term::launch(
            "/bin/sh".into(),
            vec![
                "-c".into(),
                "trap 'printf \"SIZE=%s\\n\" \"$(stty size)\"' WINCH; printf 'READY\\n'; while true; do sleep 1; done".into(),
            ],
            std::env::temp_dir(),
            TermColors::default(),
        );
        assert!(wait_text(&term, "READY").contains("READY"));

        term.resize_desktop(110, 32, 8, 16);
        assert!(wait_text(&term, "SIZE=32 110").contains("SIZE=32 110"));

        let sub = term.subscribe_pty(Some((46, 26)));
        assert!(term.has_remote_viewport());
        assert!(wait_text(&term, "SIZE=26 46").contains("SIZE=26 46"));

        // Direct desktop interaction reclaims viewport even while lease lives.
        assert!(term.reclaim_desktop_viewport(110, 32, 8, 16));
        assert!(!term.has_remote_viewport());
        assert!(term.has_remote_subscribers());
        assert!(wait_text(&term, "SIZE=32 110").contains("SIZE=32 110"));

        // A second desktop interaction is a no-op once desktop owns viewport.
        assert!(!term.reclaim_desktop_viewport(110, 32, 8, 16));

        // Subsequent remote input re-asserts mobile dimensions cleanly.
        sub.lease.reclaim_remote_viewport(46, 26);
        assert!(term.has_remote_viewport());
        let start = Instant::now();
        while term.snapshot().rows != 26 && start.elapsed() < Duration::from_secs(3) {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(term.snapshot().rows, 26);

        drop(sub.lease);
        let start = Instant::now();
        while term.snapshot().rows != 32 && start.elapsed() < Duration::from_secs(3) {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(term.snapshot().rows, 32);
    }

    #[test]
    fn key_input_snaps_scrolled_viewport_back_to_bottom() {
        let (term, _wake) = Term::launch(
            "/bin/sh".into(),
            vec![
                "-c".into(),
                "for i in $(seq 1 60); do printf 'LINE_%02d\\n' \"$i\"; done; cat".into(),
            ],
            std::env::temp_dir(),
            TermColors::default(),
        );
        term.resize(40, 10, 8, 16);
        assert!(wait_text(&term, "LINE_60").contains("LINE_60"));

        let scrolled = term.scroll_control(-20, None, None).expect("scroll up");
        assert!(scrolled.moved.is_some_and(|m| m < 0));
        let scrolled_text: String = term
            .snapshot()
            .cells
            .iter()
            .map(|r| r.iter().map(|c| c.text.as_str()).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            !scrolled_text.contains("LINE_60"),
            "viewport stayed at bottom"
        );

        term.key(KeyInput {
            key: "a".into(),
            key_char: Some("a".into()),
            shift: false,
            control: false,
            alt: false,
        });
        assert!(wait_text(&term, "LINE_60").contains("LINE_60"));
        assert_eq!(
            term.scroll_control(5, None, None)
                .and_then(|outcome| outcome.moved),
            Some(0),
            "viewport should already be at bottom after keypress"
        );
    }

    #[test]
    fn resize_remote_and_wait_waits_for_sigwinch_redraw() {
        let (term, _wake) = Term::launch(
            "/bin/sh".into(),
            vec![
                "-c".into(),
                "trap 'sleep 0.03; printf \"\\033[2J\\033[HWINCH_DONE\"' WINCH; printf 'READY'; sleep 3 & wait; sleep 1"
                    .into(),
            ],
            std::env::temp_dir(),
            TermColors::default(),
        );
        assert!(wait_text(&term, "READY").contains("READY"));

        let _sub = term.subscribe_pty(None);
        term.resize_remote_and_wait(50, 20);

        let snap = term.snapshot();
        assert_eq!(snap.rows, 20);
        assert!(
            term.content(20).unwrap_or_default().contains("WINCH_DONE"),
            "resize_remote_and_wait should return after the SIGWINCH redraw lands"
        );
    }

    #[test]
    fn requeue_pty_front_preserves_chunk_order() {
        let inbox = Inbox::new();
        assert!(inbox.push_pty(b"chunk-3".to_vec()));
        inbox.requeue_pty_front(vec![b"chunk-1".to_vec(), b"chunk-2".to_vec()]);
        match inbox.next(Some(Duration::from_millis(50))) {
            NextWork::PtyBatch(chunks) => {
                assert_eq!(
                    chunks,
                    vec![
                        b"chunk-1".to_vec(),
                        b"chunk-2".to_vec(),
                        b"chunk-3".to_vec()
                    ]
                );
            }
            _ => panic!("expected PtyBatch"),
        }
    }
}

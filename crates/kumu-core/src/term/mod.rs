//! One process and the cells its TUI has drawn.
//!
//! Used for both an agent's interactive TUI and a plain login shell. `pty`
//! starts the process. `vt` turns the byte stream into a grid and answers
//! terminal queries. `session` owns both on one thread so a query reply is
//! written back before the next read.

pub mod link;
mod pty;
mod session;
pub mod shell_env;
mod title;
mod vt;

pub use pty::SESSION_TOKEN_ENV;
pub use session::{PtyLease, PtySubscription, Term};
pub use title::shown_title;
pub use vt::{
    Cell, CursorShape, Hyperlink, KeyInput, MouseAction, MouseButton, MouseInput, MouseMods,
    ProgramBlockKind, ProgramState, Rgb, SelectStep, Snapshot, TermColors, TermNotification,
    TermProgramStatus, parse_key_spec,
};

/// The user's login shell: `$SHELL`, falling back to `/bin/sh`.
/// Load login profiles so Finder-launched terminals get the user's tool paths.
pub fn default_shell() -> (String, Vec<String>) {
    let program = std::env::var("SHELL")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "/bin/sh".into());
    (program, vec!["-l".into()])
}

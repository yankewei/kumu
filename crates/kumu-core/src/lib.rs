//! Framework-free Kumu runtime.
//!
//! Everything here is independent of GPUI/NSH so the desktop window, a future
//! headless host, and the remote protocol can share one implementation:
//! workspace state, pane layout, PTYs and VT, SQLite persistence, artifacts,
//! git, agent detection, and the local control channel.

pub mod agent;
pub mod app;
pub mod artifacts;
pub mod control;
pub mod db;
pub mod git;
pub mod term;

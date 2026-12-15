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

use std::io::{self, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

/// The user's absolute `HOME` directory, or `None` when unset or relative.
pub(crate) fn home_dir() -> Option<PathBuf> {
    let home = PathBuf::from(std::env::var_os("HOME").filter(|v| !v.is_empty())?);
    home.is_absolute().then_some(home)
}

pub(crate) fn require_home_dir() -> io::Result<PathBuf> {
    home_dir().ok_or_else(|| io::Error::other("无法确定用户主目录（HOME 未设置）"))
}

/// Atomically write `contents` to `path` with `mode`, refusing symlinks and
/// skipping the write when the existing file already matches.
pub(crate) fn write_file_atomic(
    path: &Path,
    contents: &str,
    mode: u32,
    symlink_error: &str,
) -> io::Result<bool> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    if std::fs::symlink_metadata(path).is_ok_and(|meta| meta.file_type().is_symlink()) {
        return Err(io::Error::other(format!(
            "{symlink_error}：{}",
            path.display()
        )));
    }
    if std::fs::read_to_string(path).ok().as_deref() == Some(contents) {
        return Ok(false);
    }
    let temporary = agent::integration::temporary_path(path);
    let mut out = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(mode)
        .open(&temporary)?;
    let result = (|| {
        out.write_all(contents.as_bytes())?;
        out.sync_all()?;
        drop(out);
        std::fs::rename(&temporary, path)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&temporary);
    }
    result?;
    Ok(true)
}

/// Compare two byte slices without leaking the matching prefix length through timing.
pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (left, right) in a.iter().zip(b) {
        diff |= left ^ right;
    }
    diff == 0
}

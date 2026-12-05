//! `~/.kumu/bin/kumu`: the CLI name a Kumu pane can always resolve.
//!
//! The skills tell an agent to run `kumu pane ...`. A drag-to-Applications
//! bundle never touches a directory on `PATH`, so relying on the optional
//! "install the command line tool" symlink would leave the skills broken for
//! most users. This shim gives the CLI a stable home inside `~/.kumu/bin`,
//! which every pane prepends to `PATH` (see [`super::super::term::pty`]).
//!
//! The name also has to stay *literally* `kumu`: permission allowlists match
//! the command string an agent types (`Bash(kumu pane read:*)`), so a path that
//! changes per user could never be allowlisted.
//!
//! Note: macOS login shells run `/etc/zprofile` (`path_helper`), which reorders
//! system directories ahead of inherited `PATH` entries. We deliberately avoid
//! touching `/etc/paths.d` (which requires root); `~/.kumu/bin` still resolves
//! whenever no system `kumu` binary shadows it.

use std::io::{self, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

/// Where the installed app bundle lives when Kumu is not started from one.
const INSTALLED_APP_BINARY: &str = "/Applications/Kumu.app/Contents/MacOS/kumu";

pub fn home_dir() -> Option<PathBuf> {
    crate::db::db_path()
        .parent()
        .and_then(Path::parent)
        .filter(|path| path.is_absolute())
        .map(Path::to_path_buf)
}

pub fn bin_dir() -> Option<PathBuf> {
    home_dir().map(|home| home.join(".kumu/bin"))
}

pub fn cli_path() -> Option<PathBuf> {
    bin_dir().map(|dir| dir.join("kumu"))
}

/// Binaries the shim tries when `$KUMU_APP_BINARY` is unset or stale: the
/// binary that wrote the shim, then the installed app bundle.
fn shim_binaries() -> Vec<String> {
    let mut candidates: Vec<String> = std::env::current_exe()
        .ok()
        .filter(|path| path.is_absolute())
        .map(|path| path.to_string_lossy().into_owned())
        .into_iter()
        .collect();
    if !candidates.iter().any(|path| path == INSTALLED_APP_BINARY) {
        candidates.push(INSTALLED_APP_BINARY.to_string());
    }
    candidates
}

fn shim_script(candidates: &[String]) -> String {
    let list = candidates
        .iter()
        .map(|path| format!(" '{}'", path.replace('\'', "'\\''")))
        .collect::<String>();
    format!(
        "#!/bin/sh\n\
         # Managed by Kumu. Runs this app's command line.\n\
         if [ -n \"${{KUMU_APP_BINARY:-}}\" ] && [ -x \"$KUMU_APP_BINARY\" ]; then\n\
           exec \"$KUMU_APP_BINARY\" \"$@\"\n\
         fi\n\
         for kumu_bin in{list}; do\n\
           if [ -x \"$kumu_bin\" ]; then\n\
             exec \"$kumu_bin\" \"$@\"\n\
           fi\n\
         done\n\
         echo 'kumu: no runnable Kumu binary; set KUMU_APP_BINARY' >&2\n\
         exit 127\n"
    )
}

/// Write (or refresh) `~/.kumu/bin/kumu`, returning its path.
///
/// Idempotent and cheap: the file is only rewritten when its contents change,
/// so this is safe to call on every launch. Never touches a user's own
/// `kumu` elsewhere on `PATH`.
pub fn ensure() -> io::Result<PathBuf> {
    let path = cli_path().ok_or_else(|| io::Error::other("无法确定用户主目录（HOME 未设置）"))?;
    write_shim(&path, &shim_script(&shim_binaries()))?;
    Ok(path)
}

fn write_shim(path: &Path, script: &str) -> io::Result<()> {
    if std::fs::read_to_string(path).ok().as_deref() == Some(script) {
        if !is_executable(path) {
            set_executable(path)?;
        }
        return Ok(());
    }
    let parent = path.parent().expect("shim directory");
    std::fs::create_dir_all(parent)?;
    // Never write through a symlink someone else may own.
    if std::fs::symlink_metadata(path).is_ok_and(|meta| meta.file_type().is_symlink()) {
        return Err(io::Error::other(format!(
            "{} 是符号链接，未覆盖",
            path.display()
        )));
    }
    let temporary = crate::agent::integration::temporary_path(path);
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o755)
        .open(&temporary)?;
    let result: io::Result<()> = (|| {
        file.write_all(script.as_bytes())?;
        file.sync_all()?;
        std::fs::rename(&temporary, path)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&temporary);
    }
    result
}

fn is_executable(path: &Path) -> bool {
    std::fs::metadata(path).is_ok_and(|meta| {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o111 != 0
    })
}

fn set_executable(path: &Path) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let mut permissions = std::fs::metadata(path)?.permissions();
    permissions.set_mode(permissions.mode() | 0o111);
    std::fs::set_permissions(path, permissions)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shim_quotes_candidates_and_forwards_every_argument() {
        let script = shim_script(&["/Applications/Kumu.app/Contents/MacOS/kumu".into()]);
        assert!(script.contains("exec \"$KUMU_APP_BINARY\" \"$@\""));
        assert!(script.contains(" '/Applications/Kumu.app/Contents/MacOS/kumu'"));
        assert!(script.starts_with("#!/bin/sh\n"));
    }

    #[test]
    fn shim_escapes_a_single_quote_in_the_path() {
        let script = shim_script(&["/Users/o'neil/kumu".into()]);
        assert!(script.contains("'/Users/o'\\''neil/kumu'"), "{script}");
    }

    #[test]
    fn writing_the_shim_is_idempotent_and_never_writes_through_a_symlink() {
        let dir = std::env::temp_dir().join(format!("kumu-shim-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("bin/kumu");
        let script = shim_script(&["/Applications/Kumu.app/Contents/MacOS/kumu".into()]);

        write_shim(&path, &script).expect("first write");
        assert_eq!(std::fs::read_to_string(&path).expect("shim"), script);
        assert!(is_executable(&path));
        write_shim(&path, &script).expect("repeated write");

        // A user's own `kumu` symlink is reported, not replaced.
        let foreign = dir.join("foreign");
        std::fs::write(&foreign, "#!/bin/sh\n").expect("foreign");
        std::fs::remove_file(&path).expect("unlink shim");
        std::os::unix::fs::symlink(&foreign, &path).expect("symlink");
        assert!(write_shim(&path, &script).is_err());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_shim_is_a_valid_shell_script() {
        let dir = std::env::temp_dir().join(format!("kumu-shim-sh-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("kumu");
        write_shim(
            &path,
            &shim_script(&["/Applications/Kumu.app/Contents/MacOS/kumu".into()]),
        )
        .expect("write shim");
        let status = std::process::Command::new("/bin/sh")
            .arg("-n")
            .arg(&path)
            .status()
            .expect("run sh -n");
        assert!(status.success());
        let _ = std::fs::remove_dir_all(&dir);
    }
}

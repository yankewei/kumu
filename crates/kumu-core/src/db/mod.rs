//! Local SQLite persistence for projects and the home window's last layout.
//!
//! Accessed synchronously on the UI (main) thread. Schema is created and
//! upgraded on open through `PRAGMA user_version`; tables and columns left over
//! from the removed in-app chat path are dropped there too, so an older
//! database keeps working with the current one. A database written by a newer
//! build is refused ([`OpenError::SchemaTooNew`]) rather than opened against
//! queries that no longer match it.

mod projects;
mod schema;
mod sessions;
mod settings;

use std::sync::atomic::{AtomicBool, Ordering};

use rusqlite::{Connection, Result};

use schema::prepare;

pub use sessions::{AgentSessionRecord, TitleTrust};
pub use settings::{
    SETTING_AUTO_RESUME, SETTING_FONT, SETTING_FONT_SIZE, SETTING_NOTIFICATION_SOUND,
    SETTING_NOTIFICATIONS, SETTING_ONBOARDING_DONE, SETTING_PLUGIN_WIDTH,
    SETTING_REMOTE_AUTO_START, SETTING_REMOTE_PORT, SETTING_REMOTE_PREVENT_SLEEP,
    SETTING_REMOTE_RELAY_URL, SETTING_SEEDED, SETTING_SIDEBAR_COLLAPSED_GROUPS,
    SETTING_SIDEBAR_VISIBLE, SETTING_SIDEBAR_WIDTH, SETTING_TERM_FONT, SETTING_TERM_FONT_SIZE,
    SETTING_TERMINAL_THEME, SETTING_THEME_MODE, SETTING_WINDOW_BOUNDS, db_path, get_agent_args,
    get_setting, set_agent_args, set_setting,
};

/// Set when [`Store::open`] refuses a newer-schema database so standalone
/// `set_setting` calls never write into a newer build's database.
static SETTINGS_READONLY: AtomicBool = AtomicBool::new(false);

/// A project: a directory with its own terminal panes. A worktree is a
/// project whose `parent_id` points at the repository it was created from.
#[derive(Clone, Debug)]
pub struct Project {
    pub id: i64,
    pub name: String,
    pub path: String,
    pub parent_id: Option<i64>,
}

pub struct Store {
    conn: Connection,
}

/// Why a database file could not be opened for this build.
#[derive(Debug)]
pub enum OpenError {
    Db(rusqlite::Error),
    /// The file was last written by a newer build whose schema this one does
    /// not know. Reading it as if it were current would fail on missing tables
    /// and columns, so the app keeps running from memory instead.
    SchemaTooNew {
        found: i64,
        supported: i64,
    },
}

impl std::fmt::Display for OpenError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Db(error) => write!(f, "{error}"),
            Self::SchemaTooNew { found, supported } => write!(
                f,
                "数据库版本为 {found}，高于当前 Kumu 支持的版本 {supported}，请升级 Kumu"
            ),
        }
    }
}

impl std::error::Error for OpenError {}

impl From<rusqlite::Error> for OpenError {
    fn from(error: rusqlite::Error) -> Self {
        Self::Db(error)
    }
}

impl Store {
    pub fn open(path: &std::path::Path) -> Result<Self, OpenError> {
        if path.as_os_str().is_empty() {
            return Err(OpenError::Db(rusqlite::Error::InvalidPath(
                path.to_path_buf(),
            )));
        }
        if let Some(dir) = path.parent() {
            use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
            let _ = std::fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(dir);
            let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
        }
        let conn = Connection::open(path)?;
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
        prepare(&conn)?;
        let mut store = Self { conn };
        if let Err(err) = store.init() {
            if matches!(err, OpenError::SchemaTooNew { .. }) {
                SETTINGS_READONLY.store(true, Ordering::Release);
            }
            return Err(err);
        }
        Ok(store)
    }

    /// An empty store that lives only for this process. Used when the on-disk
    /// database cannot be opened, so the window still works for this run
    /// even though nothing is saved.
    pub fn in_memory() -> Result<Self> {
        let conn = Connection::open_in_memory()?;
        prepare(&conn)?;
        let mut store = Self { conn };
        store.init().map_err(|err| match err {
            OpenError::Db(e) => e,
            OpenError::SchemaTooNew { .. } => rusqlite::Error::InvalidQuery,
        })?;
        Ok(store)
    }
}

#[cfg(test)]
mod tests {
    use super::schema::SCHEMA_VERSION;
    use super::*;

    fn store() -> Store {
        Store::in_memory().unwrap()
    }

    /// Fresh installs get the current schema directly; the retired `sessions`
    /// table and the removed TODO board never exist, even for a moment.
    #[test]
    fn a_fresh_database_starts_at_the_current_schema() {
        let store = store();
        let table_exists = |name: &str| -> i64 {
            store
                .conn
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1)",
                    [name],
                    |row| row.get(0),
                )
                .unwrap()
        };
        for table in ["projects", "workspace_state", "settings", "agent_sessions"] {
            assert_eq!(table_exists(table), 1, "{table} must exist");
        }
        for retired in ["sessions", "messages", "todos", "todo_agent_links"] {
            assert_eq!(table_exists(retired), 0, "{retired} must not exist");
        }
        let version: i64 = store
            .conn
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .unwrap();
        assert_eq!(version, SCHEMA_VERSION);

        let has_parent_id: i64 = store
            .conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM pragma_table_info('projects') WHERE name = 'parent_id')",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(has_parent_id, 1, "fresh projects must carry parent_id");
    }

    /// The on-disk store must be the one connection the whole process writes
    /// through, shared with Settings' short-lived connections: WAL and the busy
    /// timeout are what keep those writes from failing under each other.
    #[test]
    fn an_on_disk_store_uses_wal_and_enforces_foreign_keys() {
        let dir = std::env::temp_dir().join(format!(
            "kumu-db-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let store = Store::open(&dir.join("kumu.db")).unwrap();

        let mode: String = store
            .conn
            .query_row("PRAGMA journal_mode", [], |row| row.get(0))
            .unwrap();
        assert_eq!(mode, "wal");
        let foreign_keys: i64 = store
            .conn
            .query_row("PRAGMA foreign_keys", [], |row| row.get(0))
            .unwrap();
        assert_eq!(foreign_keys, 1);

        drop(store);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A file written by a newer build has already been migrated past this
    /// build's queries. Opening it must fail so the app can fall back to
    /// memory, not panic on the first read of a table that is gone.
    #[test]
    fn a_newer_schema_is_refused() {
        let dir = std::env::temp_dir().join(format!(
            "kumu-db-newer-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("kumu.db");
        let conn = Connection::open(&path).unwrap();
        conn.pragma_update(None, "user_version", SCHEMA_VERSION + 1)
            .unwrap();
        drop(conn);

        let Err(error) = Store::open(&path) else {
            panic!("a newer schema must not open");
        };
        assert!(matches!(
            error,
            OpenError::SchemaTooNew { found, supported }
                if found == SCHEMA_VERSION + 1 && supported == SCHEMA_VERSION
        ));

        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Renaming a project keeps it; deleting it removes only that row.
    #[test]
    fn project_rename_and_delete() {
        let store = store();
        let kept = store.insert_project("keep", "/keep").unwrap();
        let doomed = store.insert_project("doomed", "/doomed").unwrap();

        store.rename_project(doomed, "renamed").unwrap();
        assert!(
            store
                .projects()
                .unwrap()
                .iter()
                .any(|p| p.id == doomed && p.name == "renamed")
        );

        store.delete_project(doomed).unwrap();
        let projects = store.projects().unwrap();
        assert_eq!(projects.len(), 1);
        assert_eq!(projects[0].id, kept);
    }

    /// A worktree row hangs off its repository and is removed with it; the
    /// directory on disk is not the database's business.
    #[test]
    fn worktrees_are_children_of_their_project() {
        let store = store();
        let repo = store.insert_project("repo", "/repo").unwrap();
        let worktree = store
            .insert_worktree(repo, "feat/login", "/repo-feat-login")
            .unwrap();

        let projects = store.projects().unwrap();
        assert_eq!(
            projects
                .iter()
                .find(|project| project.id == worktree)
                .unwrap()
                .parent_id,
            Some(repo)
        );

        store.delete_project(repo).unwrap();
        assert!(
            store
                .projects()
                .unwrap()
                .iter()
                .all(|project| project.id != worktree)
        );
    }

    #[test]
    fn upgrading_from_v11_backfills_sort_order() {
        let dir = std::env::temp_dir().join(format!(
            "kumu-db-v11-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("kumu.db");
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(
            "CREATE TABLE projects (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                name TEXT NOT NULL,
                path TEXT NOT NULL,
                created_at TEXT NOT NULL DEFAULT (datetime('now')),
                parent_id INTEGER REFERENCES projects(id) ON DELETE CASCADE
            );
            INSERT INTO projects (id, name, path) VALUES (5, 'first', '/a'), (2, 'second', '/b');
            PRAGMA user_version = 11;",
        )
        .unwrap();
        drop(conn);

        let store = Store::open(&path).unwrap();
        let has_sort_order: i64 = store
            .conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM pragma_table_info('projects') WHERE name = 'sort_order')",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(has_sort_order, 1);
        let ids: Vec<i64> = store
            .projects()
            .unwrap()
            .iter()
            .map(|project| project.id)
            .collect();
        assert_eq!(ids, vec![2, 5]);

        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// The layout is one replaceable row; reading it back is what lets the
    /// home window restore its panes on the next launch.
    #[test]
    fn a_workspace_state_round_trips_and_replaces_the_previous_one() {
        let store = store();
        assert_eq!(store.workspace_state().unwrap(), None);

        store.save_workspace_state(r#"{"version":1}"#).unwrap();
        assert_eq!(
            store.workspace_state().unwrap().as_deref(),
            Some(r#"{"version":1}"#)
        );

        store
            .save_workspace_state(r#"{"version":1,"focused":7}"#)
            .unwrap();
        assert_eq!(
            store.workspace_state().unwrap().as_deref(),
            Some(r#"{"version":1,"focused":7}"#),
            "saving replaces rather than appends"
        );
        let rows: i64 = store
            .conn
            .query_row("SELECT count(*) FROM workspace_state", [], |row| row.get(0))
            .unwrap();
        assert_eq!(rows, 1);
    }

    #[test]
    fn agent_sessions_preserve_manual_titles_order_pinned_first_and_cascade_on_project_delete() {
        let store = store();
        let proj = store.insert_project("kumu", "/repo/kumu").unwrap();

        store
            .upsert_agent_session(
                proj,
                "claude",
                "s1",
                "/repo/kumu",
                "自动标题 1",
                TitleTrust::High,
            )
            .unwrap();
        store
            .upsert_agent_session(
                proj,
                "codex",
                "s2",
                "/repo/kumu/sub",
                "自动标题 2",
                TitleTrust::High,
            )
            .unwrap();

        // Manual rename prevents subsequent automatic overwrites.
        store
            .rename_agent_session(proj, "claude", "s1", "手动置顶会话")
            .unwrap();
        store
            .update_agent_session_auto_title(
                proj,
                "claude",
                "s1",
                "不应覆盖的标题",
                TitleTrust::High,
            )
            .unwrap();
        store
            .upsert_agent_session(
                proj,
                "claude",
                "s1",
                "/repo/kumu",
                "也不应覆盖",
                TitleTrust::High,
            )
            .unwrap();
        store
            .set_agent_session_pinned(proj, "claude", "s1", true)
            .unwrap();

        let rows = store.project_agent_sessions(proj).unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].agent_session_id, "s1");
        assert!(rows[0].pinned);
        assert_eq!(rows[0].title, "手动置顶会话");
        assert_eq!(rows[1].cwd, "/repo/kumu/sub");

        // Deleting the owning project cascades to its recorded sessions.
        store.delete_project(proj).unwrap();
        assert!(store.project_agent_sessions(proj).unwrap().is_empty());
    }

    #[test]
    fn fallback_titles_only_fill_empty_automatic_titles() {
        let store = store();
        let proj = store.insert_project("kumu", "/repo/kumu").unwrap();
        store
            .upsert_agent_session(
                proj,
                "claude",
                "s1",
                "/repo/kumu",
                "OSC 标题",
                TitleTrust::High,
            )
            .unwrap();

        // A first-prompt fallback neither overwrites an existing auto title nor
        // bypasses the manual rename.
        store
            .update_agent_session_auto_title(
                proj,
                "claude",
                "s1",
                "首条 prompt",
                TitleTrust::Fallback,
            )
            .unwrap();
        store
            .upsert_agent_session(
                proj,
                "claude",
                "s1",
                "/repo/kumu",
                "首条 prompt",
                TitleTrust::Fallback,
            )
            .unwrap();
        let row = store
            .agent_session_including_dismissed(proj, "claude", "s1")
            .unwrap()
            .unwrap();
        assert_eq!(row.title, "OSC 标题");

        // An empty automatic title accepts the fallback, then a high-trust live
        // title replaces it.
        store
            .upsert_agent_session(proj, "codex", "s2", "/repo/kumu", "", TitleTrust::High)
            .unwrap();
        store
            .update_agent_session_auto_title(
                proj,
                "codex",
                "s2",
                "首条 prompt",
                TitleTrust::Fallback,
            )
            .unwrap();
        let row = store
            .agent_session_including_dismissed(proj, "codex", "s2")
            .unwrap()
            .unwrap();
        assert_eq!(row.title, "首条 prompt");
        store
            .update_agent_session_auto_title(proj, "codex", "s2", "会话标题", TitleTrust::High)
            .unwrap();
        let row = store
            .agent_session_including_dismissed(proj, "codex", "s2")
            .unwrap()
            .unwrap();
        assert_eq!(row.title, "会话标题");
    }

    #[test]
    fn dismissing_hides_a_session_across_scans_until_it_runs_again() {
        let store = store();
        let proj = store.insert_project("kumu", "/repo/kumu").unwrap();
        store
            .upsert_agent_session(proj, "claude", "s1", "/repo/kumu", "会话", TitleTrust::High)
            .unwrap();
        store
            .set_agent_session_pinned(proj, "claude", "s1", true)
            .unwrap();

        store.dismiss_agent_session(proj, "claude", "s1").unwrap();
        assert!(store.project_agent_sessions(proj).unwrap().is_empty());
        assert!(store.recent_agent_sessions(10).unwrap().is_empty());

        // A live pane can still read the dismissed record, and rescanning keeps it hidden.
        let hidden = store
            .agent_session_including_dismissed(proj, "claude", "s1")
            .unwrap()
            .unwrap();
        assert_eq!(hidden.title, "会话");
        store
            .import_agent_session(proj, "claude", "s1", "/repo/kumu", "扫描会话", "")
            .unwrap();
        assert!(store.project_agent_sessions(proj).unwrap().is_empty());

        // Running the conversation again brings it back, unpinned.
        store
            .upsert_agent_session(proj, "claude", "s1", "/repo/kumu", "", TitleTrust::High)
            .unwrap();
        let rows = store.project_agent_sessions(proj).unwrap();
        assert_eq!(rows.len(), 1);
        assert!(!rows[0].pinned);
    }

    #[test]
    fn importing_a_scanned_session_never_overwrites_a_local_row() {
        let store = store();
        let proj = store.insert_project("kumu", "/repo/kumu").unwrap();
        store
            .upsert_agent_session(
                proj,
                "claude",
                "s1",
                "/repo/kumu",
                "本机标题",
                TitleTrust::High,
            )
            .unwrap();
        store
            .rename_agent_session(proj, "claude", "s1", "用户命名")
            .unwrap();
        store
            .set_agent_session_pinned(proj, "claude", "s1", true)
            .unwrap();

        // A scan that sees the same conversation inserts nothing.
        let inserted = store
            .import_agent_session(
                proj,
                "claude",
                "s1",
                "/repo/kumu",
                "扫描标题",
                "2020-01-01 00:00:00",
            )
            .unwrap();
        assert_eq!(inserted, 0);
        let rows = store.project_agent_sessions(proj).unwrap();
        assert_eq!(rows[0].title, "用户命名");
        assert!(rows[0].pinned);

        // A conversation only the scan knows is added with its own time.
        let inserted = store
            .import_agent_session(
                proj,
                "codex",
                "s2",
                "/repo/kumu",
                "扫描找到的会话",
                "2026-11-28 09:00:00",
            )
            .unwrap();
        assert_eq!(inserted, 1);
        let rows = store.project_agent_sessions(proj).unwrap();
        let imported = rows
            .iter()
            .find(|row| row.agent_session_id == "s2")
            .unwrap();
        assert_eq!(imported.title, "扫描找到的会话");
        assert_eq!(imported.last_active_at, "2026-11-28 09:00:00");
    }
}

use std::time::Duration;

use rusqlite::{Connection, Result, TransactionBehavior};

use super::{OpenError, Store};

/// How long a write waits for another connection's write to finish.
const STORE_BUSY_TIMEOUT: Duration = Duration::from_secs(5);

/// Schema version stored in `PRAGMA user_version`. Bump it with a new
/// `migrate_vN` step; opening an older database applies the steps it is
/// missing exactly once.
pub(super) const SCHEMA_VERSION: i64 = 11;

impl Store {
    pub(super) fn init(&mut self) -> Result<(), OpenError> {
        // Check `user_version` and migrate inside a single IMMEDIATE transaction
        // so concurrent launches serialize cleanly via `busy_timeout` instead
        // of hitting SQLITE_BUSY on a deferred write-lock upgrade.
        let transaction = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let version: i64 = transaction.query_row("PRAGMA user_version", [], |row| row.get(0))?;
        if version > SCHEMA_VERSION {
            return Err(OpenError::SchemaTooNew {
                found: version,
                supported: SCHEMA_VERSION,
            });
        }
        if version == 0 && !Self::has_table(&transaction, "projects")? {
            Self::create_current_schema(&transaction)?;
            transaction.pragma_update(None, "user_version", SCHEMA_VERSION)?;
            transaction.commit()?;
            return Ok(());
        }
        if version < 5 {
            Self::migrate_v5_conn(&transaction)?;
        }
        // Versions 6..=8 previously created and extended the removed TODO board tables.
        if version < 9 {
            Self::migrate_v9_conn(&transaction)?;
        }
        if version < 10 {
            Self::migrate_v10_conn(&transaction)?;
        }
        if version < 11 {
            Self::migrate_v11_conn(&transaction)?;
        }
        if version < SCHEMA_VERSION {
            transaction.pragma_update(None, "user_version", SCHEMA_VERSION)?;
        }
        transaction.commit()?;
        Ok(())
    }

    fn has_table(conn: &Connection, name: &str) -> Result<bool> {
        conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1)",
            [name],
            |row| row.get(0),
        )
    }

    /// The schema fresh installs use: the union of every surviving migration
    /// step, without the tables and columns those steps later remove.
    fn create_current_schema(conn: &Connection) -> Result<()> {
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS projects (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                name TEXT NOT NULL,
                path TEXT NOT NULL,
                created_at TEXT NOT NULL DEFAULT (datetime('now')),
                parent_id INTEGER REFERENCES projects(id) ON DELETE CASCADE
            );
            CREATE INDEX IF NOT EXISTS projects_parent
                ON projects(parent_id);
            CREATE TABLE IF NOT EXISTS workspace_state (
                id INTEGER PRIMARY KEY CHECK (id = 1),
                layout_json TEXT NOT NULL,
                updated_at TEXT NOT NULL DEFAULT (datetime('now'))
            );
            CREATE TABLE IF NOT EXISTS settings (
                key TEXT PRIMARY KEY,
                value TEXT NOT NULL
            );
            CREATE TABLE IF NOT EXISTS agent_sessions (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                project_id INTEGER NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
                agent TEXT NOT NULL,
                agent_session_id TEXT NOT NULL,
                cwd TEXT NOT NULL,
                title TEXT NOT NULL DEFAULT '',
                title_manual INTEGER NOT NULL DEFAULT 0,
                pinned INTEGER NOT NULL DEFAULT 0,
                dismissed INTEGER NOT NULL DEFAULT 0,
                created_at TEXT NOT NULL DEFAULT (datetime('now')),
                last_active_at TEXT NOT NULL DEFAULT (datetime('now')),
                UNIQUE(project_id, agent, agent_session_id)
            );
            CREATE INDEX IF NOT EXISTS agent_sessions_project_order
                ON agent_sessions(project_id, pinned DESC, last_active_at DESC);",
        )?;
        Ok(())
    }

    /// A worktree is a project that points at the repository it came from.
    fn migrate_v5_conn(conn: &Connection) -> Result<()> {
        let has_parent: bool = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('projects') WHERE name = 'parent_id')",
            [],
            |row| row.get(0),
        )?;
        if !has_parent {
            conn.execute_batch(
                "ALTER TABLE projects
                     ADD COLUMN parent_id INTEGER
                     REFERENCES projects(id) ON DELETE CASCADE;
                 CREATE INDEX IF NOT EXISTS projects_parent
                     ON projects(parent_id);",
            )?;
        }
        Ok(())
    }

    /// Drop tables and settings left behind by the removed TODO board module.
    fn migrate_v9_conn(conn: &Connection) -> Result<()> {
        conn.execute_batch(
            "DROP INDEX IF EXISTS todo_agent_links_todo_session;
             DROP INDEX IF EXISTS todo_agent_links_pane;
             DROP INDEX IF EXISTS todo_agent_links_todo;
             DROP TABLE IF EXISTS todo_agent_links;
             DROP INDEX IF EXISTS todos_pane;
             DROP INDEX IF EXISTS todos_project_status_pos;
             DROP TABLE IF EXISTS todos;",
        )?;
        let has_settings: bool = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'settings')",
            [],
            |row| row.get(0),
        )?;
        if has_settings {
            conn.execute("DELETE FROM settings WHERE key = 'todo_default_agent'", [])?;
        }
        Ok(())
    }

    /// Durable index of resumable agent conversations per project.
    fn migrate_v10_conn(conn: &Connection) -> Result<()> {
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS agent_sessions (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                project_id INTEGER NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
                agent TEXT NOT NULL,
                agent_session_id TEXT NOT NULL,
                cwd TEXT NOT NULL,
                title TEXT NOT NULL DEFAULT '',
                title_manual INTEGER NOT NULL DEFAULT 0,
                pinned INTEGER NOT NULL DEFAULT 0,
                created_at TEXT NOT NULL DEFAULT (datetime('now')),
                last_active_at TEXT NOT NULL DEFAULT (datetime('now')),
                UNIQUE(project_id, agent, agent_session_id)
            );
            CREATE INDEX IF NOT EXISTS agent_sessions_project_order
                ON agent_sessions(project_id, pinned DESC, last_active_at DESC);",
        )?;
        Ok(())
    }

    /// Soft hiding: a session the user removed from the drawer is kept (so a
    /// later run of the same conversation can bring the row back) but is no
    /// longer listed.
    fn migrate_v11_conn(conn: &Connection) -> Result<()> {
        conn.execute(
            "ALTER TABLE agent_sessions
             ADD COLUMN dismissed INTEGER NOT NULL DEFAULT 0",
            [],
        )?;
        Ok(())
    }
}

/// Connection settings shared by the store and its in-memory fallback: WAL lets
/// the settings window's short-lived connections share the file with the
/// UI-owned store, and the busy timeout covers the writes that still collide.
pub(super) fn prepare(conn: &Connection) -> Result<()> {
    conn.busy_timeout(STORE_BUSY_TIMEOUT)?;
    conn.pragma_update(None, "journal_mode", "WAL")?;
    conn.pragma_update(None, "foreign_keys", true)?;
    Ok(())
}

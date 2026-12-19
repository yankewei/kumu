use std::time::Duration;

use rusqlite::{Connection, Result, TransactionBehavior};

use super::{OpenError, Store};

/// How long a write waits for another connection's write to finish.
const STORE_BUSY_TIMEOUT: Duration = Duration::from_secs(5);

/// Schema version stored in `PRAGMA user_version`.
pub(super) const SCHEMA_VERSION: i64 = 12;

impl Store {
    pub(super) fn init(&mut self) -> Result<(), OpenError> {
        // Check `user_version` and initialize inside a single IMMEDIATE transaction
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
        if version < SCHEMA_VERSION {
            Self::create_current_schema(&transaction)?;
            Self::migrate(&transaction, version)?;
            transaction.pragma_update(None, "user_version", SCHEMA_VERSION)?;
        }
        transaction.commit()?;
        Ok(())
    }

    /// Upgrade a pre-existing database in place. Fresh installs already get
    /// the current columns from [`Self::create_current_schema`].
    fn migrate(conn: &Connection, from: i64) -> Result<()> {
        if from < 12 {
            let has_sort_order: i64 = conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM pragma_table_info('projects') WHERE name = 'sort_order')",
                [],
                |row| row.get(0),
            )?;
            if has_sort_order == 0 {
                conn.execute_batch(
                    "ALTER TABLE projects ADD COLUMN sort_order INTEGER NOT NULL DEFAULT 0;
                     UPDATE projects SET sort_order = id WHERE sort_order = 0;",
                )?;
            }
            conn.execute_batch(
                "CREATE INDEX IF NOT EXISTS projects_sort ON projects(sort_order, id);",
            )?;
        }
        Ok(())
    }

    fn create_current_schema(conn: &Connection) -> Result<()> {
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS projects (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                name TEXT NOT NULL,
                path TEXT NOT NULL,
                created_at TEXT NOT NULL DEFAULT (datetime('now')),
                parent_id INTEGER REFERENCES projects(id) ON DELETE CASCADE,
                sort_order INTEGER NOT NULL DEFAULT 0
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

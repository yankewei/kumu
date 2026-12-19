use rusqlite::{OptionalExtension, Result, params};

use super::Store;

/// How much a live title should be trusted against an existing automatic title.
///
/// Live session/OSC titles may replace an automatic title; a first-prompt
/// fallback only fills an empty one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TitleTrust {
    High,
    Fallback,
}

/// Persisted metadata for an agent conversation observed inside a project.
///
/// Online status and live pane attachment stay in memory (`KumuApp`); this
/// table stores only durable facts needed to list, pin, rename, and `--resume`
/// conversations across pane closes and app restarts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentSessionRecord {
    pub project_id: i64,
    pub agent: String,
    pub agent_session_id: String,
    pub cwd: String,
    pub title: String,
    pub title_manual: bool,
    pub pinned: bool,
    pub last_active_at: String,
}

fn map_row(row: &rusqlite::Row<'_>) -> Result<AgentSessionRecord> {
    Ok(AgentSessionRecord {
        project_id: row.get(0)?,
        agent: row.get(1)?,
        agent_session_id: row.get(2)?,
        cwd: row.get(3)?,
        title: row.get(4)?,
        title_manual: row.get::<_, i64>(5)? != 0,
        pinned: row.get::<_, i64>(6)? != 0,
        last_active_at: row.get(7)?,
    })
}

impl Store {
    /// Insert or refresh a resumable agent session in `project_id`.
    ///
    /// Preserves `title_manual` titles set by the user and keeps the existing
    /// non-empty `cwd` / `title` when an incremental update passes an empty one.
    /// A fallback title only fills an empty automatic title.
    pub fn upsert_agent_session(
        &self,
        project_id: i64,
        agent: &str,
        session_id: &str,
        cwd: &str,
        title: &str,
        trust: TitleTrust,
    ) -> Result<()> {
        let title = title.trim();
        let cwd = cwd.trim();
        let fallback_title = i64::from(matches!(trust, TitleTrust::Fallback));
        self.conn.execute(
            "INSERT INTO agent_sessions (
                 project_id, agent, agent_session_id, cwd, title,
                 created_at, last_active_at
             )
             VALUES (?1, ?2, ?3, ?4, ?5, datetime('now'), datetime('now'))
             ON CONFLICT(project_id, agent, agent_session_id) DO UPDATE SET
                 cwd = CASE
                     WHEN excluded.cwd != '' THEN excluded.cwd
                     ELSE agent_sessions.cwd
                 END,
                 title = CASE
                     WHEN agent_sessions.title_manual != 0 THEN agent_sessions.title
                     WHEN excluded.title = '' THEN agent_sessions.title
                     WHEN ?6 != 0 AND agent_sessions.title != '' THEN agent_sessions.title
                     ELSE excluded.title
                 END,
                 last_active_at = datetime('now'),
                 dismissed = 0",
            params![project_id, agent, session_id, cwd, title, fallback_title],
        )?;
        Ok(())
    }

    /// Update an automatic title reported for `(project_id, agent, session_id)`
    /// without disturbing user-renamed entries or creating a row on its own.
    /// Fallback titles only fill an empty automatic title; high-trust live
    /// titles may replace an existing automatic one.
    pub fn update_agent_session_auto_title(
        &self,
        project_id: i64,
        agent: &str,
        session_id: &str,
        title: &str,
        trust: TitleTrust,
    ) -> Result<()> {
        let title = title.trim();
        if title.is_empty() {
            return Ok(());
        }
        let fallback_title = i64::from(matches!(trust, TitleTrust::Fallback));
        self.conn.execute(
            "UPDATE agent_sessions
             SET title = ?4,
                 last_active_at = datetime('now')
             WHERE project_id = ?1
               AND agent = ?2
               AND agent_session_id = ?3
               AND title_manual = 0
               AND (?5 = 0 OR title = '')",
            params![project_id, agent, session_id, title, fallback_title],
        )?;
        Ok(())
    }

    /// Refresh `last_active_at` when an existing session transitions state.
    pub fn touch_agent_session(
        &self,
        project_id: i64,
        agent: &str,
        session_id: &str,
    ) -> Result<()> {
        self.conn.execute(
            "UPDATE agent_sessions
             SET last_active_at = datetime('now')
             WHERE project_id = ?1
               AND agent = ?2
               AND agent_session_id = ?3",
            params![project_id, agent, session_id],
        )?;
        Ok(())
    }

    /// Pin or unpin a session inside its owning project.
    pub fn set_agent_session_pinned(
        &self,
        project_id: i64,
        agent: &str,
        session_id: &str,
        pinned: bool,
    ) -> Result<()> {
        self.conn.execute(
            "UPDATE agent_sessions
             SET pinned = ?4
             WHERE project_id = ?1
               AND agent = ?2
               AND agent_session_id = ?3",
            params![project_id, agent, session_id, i64::from(pinned)],
        )?;
        Ok(())
    }

    /// Set a user-chosen title (`title_manual = 1`). Passing an empty string
    /// clears `title_manual` so future agent-reported titles can populate it.
    pub fn rename_agent_session(
        &self,
        project_id: i64,
        agent: &str,
        session_id: &str,
        title: &str,
    ) -> Result<()> {
        let trimmed = title.trim();
        if trimmed.is_empty() {
            self.conn.execute(
                "UPDATE agent_sessions
                 SET title_manual = 0
                 WHERE project_id = ?1
                   AND agent = ?2
                   AND agent_session_id = ?3",
                params![project_id, agent, session_id],
            )?;
        } else {
            self.conn.execute(
                "UPDATE agent_sessions
                 SET title = ?4,
                     title_manual = 1
                 WHERE project_id = ?1
                   AND agent = ?2
                   AND agent_session_id = ?3",
                params![project_id, agent, session_id, trimmed],
            )?;
        }
        Ok(())
    }

    /// Hide a session from the drawer without forgetting it. The CLI's own
    /// on-disk conversation files are untouched, and running the conversation
    /// again brings the row back (`upsert_agent_session` clears `dismissed`).
    pub fn dismiss_agent_session(
        &self,
        project_id: i64,
        agent: &str,
        session_id: &str,
    ) -> Result<()> {
        self.conn.execute(
            "UPDATE agent_sessions
             SET dismissed = 1, pinned = 0
             WHERE project_id = ?1
               AND agent = ?2
               AND agent_session_id = ?3",
            params![project_id, agent, session_id],
        )?;
        Ok(())
    }

    /// Forget a session entry outright. Used when the conversation itself is
    /// gone (a resume that failed), so a scan cannot bring it back; a user's
    /// "remove from list" is [`Self::dismiss_agent_session`] instead.
    pub fn delete_agent_session(
        &self,
        project_id: i64,
        agent: &str,
        session_id: &str,
    ) -> Result<()> {
        self.conn.execute(
            "DELETE FROM agent_sessions
             WHERE project_id = ?1
               AND agent = ?2
               AND agent_session_id = ?3",
            params![project_id, agent, session_id],
        )?;
        Ok(())
    }

    /// Import a conversation discovered on disk. Existing rows are left alone:
    /// a scanned session must never overwrite a user's title, pin, dismissal,
    /// or a newer activity time.
    pub fn import_agent_session(
        &self,
        project_id: i64,
        agent: &str,
        session_id: &str,
        cwd: &str,
        title: &str,
        last_active_at: &str,
    ) -> Result<usize> {
        let title = title.trim();
        let cwd = cwd.trim();
        let last_active_at = last_active_at.trim();
        self.conn.execute(
            "INSERT INTO agent_sessions (
                 project_id, agent, agent_session_id, cwd, title,
                 created_at, last_active_at
             )
             VALUES (
                 ?1, ?2, ?3, ?4, ?5,
                 CASE WHEN ?6 != '' THEN ?6 ELSE datetime('now') END,
                 CASE WHEN ?6 != '' THEN ?6 ELSE datetime('now') END
             )
             ON CONFLICT(project_id, agent, agent_session_id) DO NOTHING",
            params![project_id, agent, session_id, cwd, title, last_active_at],
        )
    }

    pub fn agent_session_including_dismissed(
        &self,
        project_id: i64,
        agent: &str,
        session_id: &str,
    ) -> Result<Option<AgentSessionRecord>> {
        let mut stmt = self.conn.prepare(
            "SELECT project_id, agent, agent_session_id, cwd, title,
                    title_manual, pinned, last_active_at
             FROM agent_sessions
             WHERE project_id = ?1
               AND agent = ?2
               AND agent_session_id = ?3",
        )?;
        stmt.query_row(params![project_id, agent, session_id], map_row)
            .optional()
    }

    /// Move every recorded session from `from_project` to `to_project`.
    /// Sessions that already exist under the target are kept once and the
    /// duplicate source row is dropped, so merging a temporary project never
    /// loses history.
    pub fn move_agent_sessions(&self, from_project: i64, to_project: i64) -> Result<()> {
        self.conn.execute(
            "UPDATE OR IGNORE agent_sessions SET project_id = ?1 WHERE project_id = ?2",
            params![to_project, from_project],
        )?;
        self.conn.execute(
            "DELETE FROM agent_sessions WHERE project_id = ?1",
            params![from_project],
        )?;
        Ok(())
    }

    /// All recorded sessions belonging to `project_id`, pinned first and then
    /// most recently active first.
    pub fn project_agent_sessions(&self, project_id: i64) -> Result<Vec<AgentSessionRecord>> {
        let mut stmt = self.conn.prepare(
            "SELECT project_id, agent, agent_session_id, cwd, title,
                    title_manual, pinned, last_active_at
             FROM agent_sessions
             WHERE project_id = ?1
               AND dismissed = 0
             ORDER BY pinned DESC, last_active_at DESC, id DESC",
        )?;
        let rows = stmt.query_map([project_id], map_row)?;
        rows.collect()
    }

    /// Recent sessions across all projects (for the `⌘K` Command Palette).
    pub fn recent_agent_sessions(&self, limit: usize) -> Result<Vec<AgentSessionRecord>> {
        let mut stmt = self.conn.prepare(
            "SELECT project_id, agent, agent_session_id, cwd, title,
                    title_manual, pinned, last_active_at
             FROM agent_sessions
             WHERE dismissed = 0
             ORDER BY pinned DESC, last_active_at DESC, id DESC
             LIMIT ?1",
        )?;
        let rows = stmt.query_map([limit as i64], map_row)?;
        rows.collect()
    }
}
